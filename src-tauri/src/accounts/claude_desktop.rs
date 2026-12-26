use super::*;
use std::io::Read;

const FILE: &str = "plan-usage-history.json";
const MAX_SIZE: u64 = 8 * 1024 * 1024;
const MAX_AGE: u64 = 3600;
const INVALID: &str = "Không đọc được lịch sử hạn mức Claude Desktop. Hãy thử làm mới.";
const EMPTY: &str = "Claude Desktop chưa ghi phần trăm hạn mức. Mở Settings → Usage trong Claude Desktop rồi thử lại.";
const STALE: &str = "Dữ liệu Claude Desktop đã quá một giờ. Mở ứng dụng để cập nhật.";

#[derive(Deserialize)]
struct History {
    version: u8,
    samples: Vec<Value>,
}

fn read_history(path: &Path) -> R<Option<History>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(INVALID.into()),
    };
    if !meta.is_file() || meta.len() > MAX_SIZE {
        return Err(INVALID.into());
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(MAX_SIZE + 1).read_to_end(&mut bytes))
        .map_err(|_| INVALID)?;
    if bytes.len() as u64 > MAX_SIZE {
        return Err(INVALID.into());
    }
    let history: History = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
    if history.version != 2 {
        return Err(INVALID.into());
    }
    Ok(Some(history))
}

// The desktop history identifies organizations, not the Chrome account or a reset time.
fn collect(paths: &[PathBuf], now: u64) -> R<Value> {
    let mut latest = BTreeMap::new();
    let mut found = false;
    let mut unreadable = false;
    for path in paths {
        let history = match read_history(path) {
            Ok(Some(h)) => h,
            Ok(None) => continue,
            Err(_) => {
                unreadable = true;
                continue;
            }
        };
        found = true;
        for sample in history.samples {
            let Some(t) = sample["t"]
                .as_u64()
                .filter(|t| *t > 0 && *t / 1000 <= now + 60)
            else {
                continue;
            };
            let Some(org) = sample["org"]
                .as_str()
                .filter(|s| !s.trim().is_empty() && s.len() <= 128)
            else {
                continue;
            };
            let key = format!("{:x}", Sha256::digest(org));
            let entry = latest.entry(key).or_insert((0, Value::Null));
            if t >= entry.0 {
                *entry = (t, sample["u"].clone());
            }
        }
    }
    if !found && unreadable {
        return Err(INVALID.into());
    }
    let mut cards = Vec::new();
    let mut stale = false;
    for (key, (t, usage)) in latest {
        let windows: Vec<_> = [("fh", 300), ("sd", 10080)]
            .into_iter()
            .filter_map(|(kind, minutes)| {
                let used = usage[kind].as_f64().filter(|n| (0.0..=100.0).contains(n))?;
                Some(json!({"used":used,"minutes":minutes,"kind":kind,"group":"Claude Desktop"}))
            })
            .collect();
        if windows.is_empty() {
            continue;
        }
        if now.saturating_sub(t / 1000) > MAX_AGE {
            stale = true;
            continue;
        }
        cards.push(json!({"organization":&key[..10],"observed":t/1000,"windows":windows}));
    }
    cards.sort_by_key(|card| std::cmp::Reverse(card["observed"].as_u64()));
    let note = if unreadable {
        Some(INVALID)
    } else if stale {
        Some(STALE)
    } else if cards.is_empty() {
        Some(if found {
            EMPTY
        } else {
            "Mở Claude Desktop và đăng nhập để ứng dụng ghi hạn mức."
        })
    } else {
        None
    };
    Ok(json!({"cards":cards,"note":note}))
}

#[tauri::command]
pub async fn claude_desktop_usage() -> R<Value> {
    let paths = [
        folder("APPDATA")?.join("Claude").join(FILE),
        folder("LOCALAPPDATA")?
            .join("Packages/Claude_pzs8sxrjxfjjc/LocalCache/Roaming/Claude")
            .join(FILE),
    ];
    tauri::async_runtime::spawn_blocking(move || collect(&paths, unix_secs()))
        .await
        .map_err(|_| INVALID)?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn uses_newest_sample_per_org_without_exposing_identity() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = [tmp.path().join("classic"), tmp.path().join("msix")];
        let write = |n: usize, samples: Value| {
            fs::write(
                &paths[n],
                json!({"version":2,"samples":samples}).to_string(),
            )
            .unwrap()
        };
        write(
            0,
            json!([{"org":"private-a","t":9000000,"u":{"fh":71}},{"org":"private-b","t":8000000,"u":{"sd":100}}]),
        );
        write(
            1,
            json!([{"org":"private-a","t":9800000,"u":{"fh":0,"sd":12.5}},{"org":"private-a","t":9050000,"u":{"fh":99}}]),
        );
        let result = collect(&paths, 10000).unwrap();
        assert_eq!(result["cards"].as_array().unwrap().len(), 2);
        assert_eq!(result["cards"][0]["windows"][0]["used"], 0.);
        assert_eq!(result["cards"][0]["windows"][1]["used"], 12.5);
        assert_eq!(result["cards"][1]["windows"][0]["used"], 100.);
        assert!(!result.to_string().contains("private"));
        assert_eq!(collect(&paths, 20000).unwrap()["note"], STALE);
    }
    #[test]
    fn missing_corrupt_or_empty_is_not_zero() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = [tmp.path().join(FILE)];
        assert_eq!(collect(&paths, 1000).unwrap()["cards"], json!([]));
        for raw in ["{", r#"{"version":3,"samples":[]}"#] {
            fs::write(&paths[0], raw).unwrap();
            assert!(collect(&paths, 1000).is_err());
        }
        fs::write(&paths[0],r#"{"version":2,"samples":[{"t":800000,"org":"a","u":{"fh":10}},{"t":900000,"org":"a","u":{}},{"t":999000,"org":"b","u":{"fh":-1,"sd":101}},{"t":9999999,"org":"a","u":{"fh":33}}]}"#).unwrap();
        let result = collect(&paths, 1000).unwrap();
        assert_eq!(result["cards"], json!([]));
        assert_eq!(result["note"], EMPTY);
    }
}

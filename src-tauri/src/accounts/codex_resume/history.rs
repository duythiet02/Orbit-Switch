//! Codex owns these databases. Never migrate, write or synthesize chat records.
use super::*;
use rusqlite::{Connection, OpenFlags, OptionalExtension};

fn db(home: &Path, file: &str) -> R<Connection> {
    let path = home.join(file);
    if path.is_symlink() {
        return Err(HISTORY.into());
    }
    let db =
        Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|_| HISTORY)?;
    db.busy_timeout(Duration::from_millis(900))
        .map_err(|_| HISTORY)?;
    Ok(db)
}

pub(crate) fn valid(id: &str) -> bool {
    id.len() == 36 && uuid::Uuid::parse_str(id).is_ok_and(|v| v.to_string() == id)
}

#[derive(Serialize, Clone)]
pub struct Choice {
    pub id: String,
    pub title: String,
    pub failed: bool,
}

fn active_lock_ids(home: &Path) -> Vec<String> {
    let dir = home.join("thread-writer-locks");
    if dir.is_symlink() {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(stem) = name.to_str().and_then(|s| s.strip_suffix(".lock")) else {
            continue;
        };
        if valid(stem) && matches!(platform::held(home, stem), Ok(true)) {
            ids.push(stem.to_owned());
            if ids.len() >= 128 {
                break;
            }
        }
    }
    ids
}

pub(super) fn choices(
    home: &Path,
    account: &Identity,
    resumed_threads: &std::collections::HashSet<String>,
) -> R<Vec<Choice>> {
    let sdb = db(home, "state_5.sqlite")?;
    let locks_dir = home.join("thread-writer-locks");
    let mut candidate_rows: Vec<Choice> = Vec::new();
    if locks_dir.is_dir() && !locks_dir.is_symlink() {
        let held_ids = active_lock_ids(home);
        if held_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut stmt = sdb
            .prepare(
                "SELECT id,substr(coalesce(nullif(name,''),title,''),1,90),creator_account_id,creator_user_id
 FROM threads WHERE id=?1 AND archived=0 AND model_provider=?2 AND history_mode='paginated'
 AND creator_account_id IS NOT NULL AND creator_user_id IS NOT NULL
 AND source IN ('vscode','appServer','cli')",
            )
            .map_err(|_| HISTORY)?;
        for tid in held_ids {
            let row = stmt
                .query_row([&tid, PROVIDER], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                })
                .optional()
                .map_err(|_| HISTORY)?;
            if let Some((id, title, acct_id, user_id)) = row {
                let owns = acct_id == account.workspace && user_id == account.user;
                if owns || resumed_threads.contains(&id) {
                    candidate_rows.push(Choice {
                        id,
                        title,
                        failed: false,
                    });
                }
            }
        }
    } else {
        let mut stmt = sdb
            .prepare(
                "SELECT id,substr(coalesce(nullif(name,''),title,''),1,90)
 FROM threads WHERE archived=0 AND creator_account_id=?1 AND creator_user_id=?2
 AND model_provider=?3 AND history_mode='paginated' AND source IN ('vscode','appServer','cli')
 ORDER BY updated_at DESC LIMIT 64",
            )
            .map_err(|_| HISTORY)?;
        let rows = stmt
            .query_map([&account.workspace, &account.user, PROVIDER], |row| {
                Ok(Choice {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    failed: false,
                })
            })
            .map_err(|_| HISTORY)?;
        for row in rows {
            let c = row.map_err(|_| HISTORY)?;
            if valid(&c.id) && matches!(platform::held(home, &c.id), Ok(true)) {
                candidate_rows.push(c);
            }
        }
    }
    let mut choices = Vec::new();
    let hist = db(home, "thread_history_1.sqlite").ok();
    for mut c in candidate_rows {
        let Some(ref hdb) = hist else {
            return Err(HISTORY.into());
        };
        let Some(last) = latest_on(hdb, &c.id)? else {
            continue;
        };
        c.failed = last.exhausted(unix_secs());
        choices.push(c);
    }
    choices.sort_by_key(|c| !c.failed);
    Ok(choices)
}

pub(super) fn has_queued_items(home: &Path) -> R<bool> {
    let queue_path = home.join("queue_1.sqlite");
    if !queue_path.exists() {
        return Ok(false);
    }
    let queue = db(home, "queue_1.sqlite")?;
    queue
        .query_row("SELECT EXISTS(SELECT 1 FROM queued_items)", [], |r| {
            r.get::<_, bool>(0)
        })
        .map_err(|_| HISTORY.into())
}

pub(super) fn has_orbit_resume_after(home: &Path, thread_id: &str, turn_id: &str) -> R<bool> {
    let dbh = db(home, "thread_history_1.sqlite")?;
    let ord: Option<i64> = dbh
        .query_row(
            "SELECT rollout_ordinal FROM thread_turns WHERE thread_id=?1 AND turn_id=?2 LIMIT 1",
            [thread_id, turn_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| HISTORY)?;
    let Some(base_ord) = ord else {
        return Ok(false);
    };
    let found: bool = dbh
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM thread_turns t
                JOIN thread_items i ON i.thread_id=t.thread_id AND i.turn_id=t.turn_id
                WHERE t.thread_id=?1 AND t.rollout_ordinal>?2
                  AND i.item_type='userMessage'
                  AND json_extract(i.item_json,'$.clientId') LIKE 'orbit-resume-%'
            )",
            rusqlite::params![thread_id, base_ord],
            |r| r.get(0),
        )
        .map_err(|_| HISTORY)?;
    Ok(found)
}

pub struct Turn {
    pub id: String,
    pub status: String,
    error: Option<String>,
    completed: Option<u64>,
    pub client: Option<String>,
}
impl Turn {
    pub fn quota_failed(&self) -> bool {
        self.status == "failed" && self.error.as_deref() == Some("usageLimitExceeded")
    }
    pub fn exhausted(&self, now: u64) -> bool {
        self.quota_failed()
            && self
                .completed
                .is_some_and(|t| t <= now + 5 && now.saturating_sub(t) <= 900)
    }
}
fn opt_text(r: &rusqlite::Row<'_>, idx: usize) -> rusqlite::Result<Option<String>> {
    match r.get::<_, rusqlite::types::Value>(idx)? {
        rusqlite::types::Value::Text(s) => Ok(Some(s)),
        _ => Ok(None),
    }
}
fn latest_on(db: &Connection, id: &str) -> R<Option<Turn>> {
    db.query_row("SELECT turn_id,status,json_extract(error_json,'$.codexErrorInfo'),completed_at,
 (SELECT json_extract(item_json,'$.clientId') FROM thread_items i WHERE i.thread_id=t.thread_id AND i.turn_id=t.turn_id AND item_type='userMessage' ORDER BY i.rollout_ordinal LIMIT 1)
 FROM thread_turns t WHERE thread_id=?1 ORDER BY rollout_ordinal DESC LIMIT 1",[id],|r| Ok(Turn{id:r.get(0)?,status:r.get(1)?,error:opt_text(r,2)?,completed:r.get(3)?,client:opt_text(r,4)?})).optional().map_err(|_|HISTORY.into())
}
pub(super) fn latest(home: &Path, id: &str) -> R<Option<Turn>> {
    let db = db(home, "thread_history_1.sqlite")?;
    latest_on(&db, id)
}

/// Returns the latest turn ID initiated directly by the user (not `orbit-resume-*`).
/// Used to reset per-task recovery chains when the user starts new work in the same thread (BUG-11).
pub(super) fn latest_user_turn_id(home: &Path, thread_id: &str) -> R<Option<String>> {
    let db = db(home, "thread_history_1.sqlite")?;
    db.query_row(
        "SELECT t.turn_id FROM thread_turns t
         WHERE t.thread_id=?1
           AND NOT EXISTS (
             SELECT 1 FROM thread_items i
             WHERE i.thread_id=t.thread_id AND i.turn_id=t.turn_id
               AND i.item_type='userMessage'
               AND json_extract(i.item_json,'$.clientId') LIKE 'orbit-resume-%'
           )
         ORDER BY t.rollout_ordinal DESC LIMIT 1",
        [thread_id],
        |r| r.get::<_, String>(0),
    )
    .optional()
    .map_err(|_| HISTORY.into())
}

pub(super) fn clear_to_exit(home: &Path, id: &str, turn: &str, allow_stale: bool) -> R<()> {
    let dbh = db(home, "thread_history_1.sqlite")?;
    let mut query=dbh.prepare("SELECT DISTINCT thread_id FROM thread_turns t
 WHERE (completed_at IS NULL OR status NOT IN ('failed','interrupted','completed'))
 AND NOT EXISTS (SELECT 1 FROM thread_turns newer WHERE newer.thread_id=t.thread_id AND newer.rollout_ordinal>t.rollout_ordinal)").map_err(|_|HISTORY)?;
    for row in query
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|_| HISTORY)?
    {
        let other = row.map_err(|_| HISTORY)?;
        if !valid(&other) || platform::held(home, &other)? {
            return Err(OTHER.into());
        }
    }
    let queue_path = home.join("queue_1.sqlite");
    if queue_path.exists() {
        let queue = db(home, "queue_1.sqlite")?;
        if queue
            .query_row("SELECT EXISTS(SELECT 1 FROM queued_items)", [], |r| {
                r.get::<_, bool>(0)
            })
            .map_err(|_| HISTORY)?
        {
            return Err(OTHER.into());
        }
    }
    if !latest_on(&dbh, id)?.is_some_and(|t| {
        t.id == turn
            && if allow_stale {
                t.quota_failed()
            } else {
                t.exhausted(unix_secs())
            }
    }) {
        return Err(CHANGED.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strict_quota_trigger() {
        let mut t = Turn {
            id: "x".into(),
            status: "failed".into(),
            error: Some("usageLimitExceeded".into()),
            completed: Some(100),
            client: None,
        };
        assert!(t.exhausted(120));
        assert!(!t.exhausted(1001));
        t.status = "inProgress".into();
        assert!(!t.exhausted(120));
        t.status = "failed".into();
        t.error = Some("rateLimitExceeded".into());
        assert!(!t.exhausted(120));
        assert!(!valid("../some-thread"));
        assert!(!valid("codex://threads/new"));
    }

    #[test]
    fn clear_to_exit_allows_missing_queue_db() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let db = Connection::open(home.join("thread_history_1.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE thread_turns (thread_id TEXT, turn_id TEXT, status TEXT, error_json TEXT, completed_at INTEGER, rollout_ordinal INTEGER);
             CREATE TABLE thread_items (thread_id TEXT, turn_id TEXT, item_type TEXT, item_json TEXT, rollout_ordinal INTEGER);",
        )
        .unwrap();
        let tid = "11111111-1111-4111-8111-111111111111";
        let now = unix_secs() as i64;
        db.execute(
            "INSERT INTO thread_turns VALUES (?1, 't1', 'failed', '{\"codexErrorInfo\":\"usageLimitExceeded\"}', ?2, 1)",
            rusqlite::params![tid, now],
        )
        .unwrap();
        drop(db);
        assert!(clear_to_exit(home, tid, "t1", false).is_ok());

        // Turn older than 900s: exhausted() is false, quota_failed() stays true for pending recovery.
        let old_ts = unix_secs().saturating_sub(3600) as i64;
        let db = Connection::open(home.join("thread_history_1.sqlite")).unwrap();
        db.execute(
            "UPDATE thread_turns SET completed_at = ?1 WHERE turn_id = 't1'",
            rusqlite::params![old_ts],
        )
        .unwrap();
        drop(db);
        assert!(clear_to_exit(home, tid, "t1", false).is_err());
        assert!(clear_to_exit(home, tid, "t1", true).is_ok());

        // A newer user turn invalidates recovery even when allow_stale is true.
        let db = Connection::open(home.join("thread_history_1.sqlite")).unwrap();
        db.execute(
            "INSERT INTO thread_turns VALUES (?1, 't2', 'completed', NULL, ?2, 2)",
            rusqlite::params![tid, unix_secs() as i64],
        )
        .unwrap();
        drop(db);
        assert_eq!(clear_to_exit(home, tid, "t1", true).unwrap_err(), CHANGED);
    }

    #[test]
    fn active_first_scan_finds_held_thread_beyond_64_and_resumed_thread() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let locks = home.join("thread-writer-locks");
        fs::create_dir_all(&locks).unwrap();
        let sdb = Connection::open(home.join("state_5.sqlite")).unwrap();
        sdb.execute_batch(
            "CREATE TABLE threads (id TEXT, name TEXT, title TEXT, archived INTEGER, creator_account_id TEXT, creator_user_id TEXT, model_provider TEXT, history_mode TEXT, source TEXT, updated_at INTEGER);",
        )
        .unwrap();
        let hdb = Connection::open(home.join("thread_history_1.sqlite")).unwrap();
        hdb.execute_batch(
            "CREATE TABLE thread_turns (thread_id TEXT, turn_id TEXT, status TEXT, error_json TEXT, completed_at INTEGER, rollout_ordinal INTEGER);
             CREATE TABLE thread_items (thread_id TEXT, turn_id TEXT, item_type TEXT, item_json TEXT, rollout_ordinal INTEGER);",
        )
        .unwrap();
        let now = unix_secs() as i64;
        let old_tid = "00000000-0000-4000-8000-000000000075".to_owned();
        let resumed_tid = "00000000-0000-4000-8000-000000000099".to_owned();
        for i in 1..=80 {
            let tid = if i == 75 {
                old_tid.clone()
            } else {
                format!("00000000-0000-4000-8000-{i:012}")
            };
            sdb.execute(
                "INSERT INTO threads VALUES (?1, 't', 't', 0, 'ws-a', 'u-a', ?2, 'paginated', 'vscode', ?3)",
                rusqlite::params![tid, PROVIDER, now + (100 - i)],
            )
            .unwrap();
            hdb.execute(
                "INSERT INTO thread_turns VALUES (?1, 'turn1', 'completed', NULL, ?2, 1)",
                rusqlite::params![tid, now],
            )
            .unwrap();
        }
        // A partially initialized, unrelated thread must neither abort the scan nor become eligible.
        let incomplete = "00000000-0000-4000-8000-000000000001";
        sdb.execute(
            "UPDATE threads SET creator_user_id=NULL WHERE id=?1",
            [incomplete],
        )
        .unwrap();
        let incomplete_lock = fs::File::create(locks.join(format!("{incomplete}.lock"))).unwrap();
        fs2::FileExt::lock_exclusive(&incomplete_lock).unwrap();
        // Thread created by Account A, resumed on Account B
        sdb.execute(
            "INSERT INTO threads VALUES (?1, 'res', 'res', 0, 'ws-a', 'u-a', ?2, 'paginated', 'vscode', ?3)",
            rusqlite::params![resumed_tid, PROVIDER, now],
        )
        .unwrap();
        hdb.execute(
            "INSERT INTO thread_turns VALUES (?1, 'turn1', 'failed', '{\"codexErrorInfo\":\"usageLimitExceeded\"}', ?2, 1)",
            rusqlite::params![resumed_tid, now],
        )
        .unwrap();
        drop(sdb);
        drop(hdb);

        // Hold exclusive lock on thread #75 and the resumed thread
        let f1 = fs::File::create(locks.join(format!("{old_tid}.lock"))).unwrap();
        fs2::FileExt::lock_exclusive(&f1).unwrap();
        let f2 = fs::File::create(locks.join(format!("{resumed_tid}.lock"))).unwrap();
        fs2::FileExt::lock_exclusive(&f2).unwrap();

        let acct_a = Identity {
            workspace: "ws-a".into(),
            user: "u-a".into(),
            email: "a@example.com".into(),
        };
        let found_a = choices(home, &acct_a, &std::collections::HashSet::new()).unwrap();
        assert!(found_a.iter().any(|c| c.id == old_tid));
        assert!(!found_a.iter().any(|c| c.id == incomplete));

        let acct_b = Identity {
            workspace: "ws-b".into(),
            user: "u-b".into(),
            email: "b@example.com".into(),
        };
        let mut resumed = std::collections::HashSet::new();
        resumed.insert(resumed_tid.clone());
        let found_b = choices(home, &acct_b, &resumed).unwrap();
        assert_eq!(found_b.len(), 1);
        assert_eq!(found_b[0].id, resumed_tid);
        assert!(found_b[0].failed);
    }

    #[test]
    fn latest_user_turn_id_skips_orbit_resume_turns() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let tid = "22222222-2222-4222-8222-222222222222";
        let hdb = Connection::open(home.join("thread_history_1.sqlite")).unwrap();
        hdb.execute_batch(
            "CREATE TABLE thread_turns (thread_id TEXT, turn_id TEXT, status TEXT, error_json TEXT, completed_at INTEGER, rollout_ordinal INTEGER);
             CREATE TABLE thread_items (thread_id TEXT, turn_id TEXT, item_type TEXT, item_json TEXT, rollout_ordinal INTEGER);",
        )
        .unwrap();
        hdb.execute(
            "INSERT INTO thread_turns VALUES (?1, 'user-1', 'failed', '{\"codexErrorInfo\":\"usageLimitExceeded\"}', 100, 1)",
            [tid],
        )
        .unwrap();
        hdb.execute(
            "INSERT INTO thread_items VALUES (?1, 'user-1', 'userMessage', '{\"clientId\":\"u-orig\"}', 1)",
            [tid],
        )
        .unwrap();
        hdb.execute(
            "INSERT INTO thread_turns VALUES (?1, 'res-1', 'failed', '{\"codexErrorInfo\":\"usageLimitExceeded\"}', 200, 2)",
            [tid],
        )
        .unwrap();
        hdb.execute(
            "INSERT INTO thread_items VALUES (?1, 'res-1', 'userMessage', '{\"clientId\":\"orbit-resume-abc\"}', 2)",
            [tid],
        )
        .unwrap();
        assert_eq!(
            latest_user_turn_id(home, tid).unwrap().as_deref(),
            Some("user-1")
        );
        hdb.execute(
            "INSERT INTO thread_turns VALUES (?1, 'user-2', 'failed', '{\"codexErrorInfo\":\"usageLimitExceeded\"}', 300, 3)",
            [tid],
        )
        .unwrap();
        hdb.execute(
            "INSERT INTO thread_items VALUES (?1, 'user-2', 'userMessage', '{\"clientId\":\"u-next\"}', 3)",
            [tid],
        )
        .unwrap();
        assert_eq!(
            latest_user_turn_id(home, tid).unwrap().as_deref(),
            Some("user-2")
        );
    }
}

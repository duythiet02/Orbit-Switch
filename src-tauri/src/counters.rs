//! Read only the counters and model metadata of completed Desktop steps.
//! Field numbers follow the format documented in CC Switch session_usage_agy.
use prost::Message;
use rusqlite::{Connection, OpenFlags};
use std::path::Path;
#[derive(Message)]
struct Step {
    #[prost(message, optional, tag = "9")]
    counts: Option<Counts>,
    #[prost(message, optional, tag = "20")]
    origin: Option<Origin>,
}
#[derive(Message)]
struct Counts {
    #[prost(uint32, tag = "2")]
    input: u32,
    #[prost(uint32, tag = "3")]
    output: u32,
    #[prost(uint32, tag = "4")]
    write: u32,
    #[prost(uint32, tag = "5")]
    read: u32,
    #[prost(uint32, tag = "9")]
    reasoning: u32,
    #[prost(uint32, optional, tag = "10")]
    visible: Option<u32>,
}
#[derive(Message)]
struct Origin {
    #[prost(uint64, tag = "3")]
    idx: u64,
    #[prost(string, tag = "4")]
    source: String,
}
#[derive(Message)]
struct Generation {
    #[prost(message, optional, tag = "1")]
    model: Option<Model>,
}
#[derive(Message)]
struct Model {
    #[prost(string, tag = "19")]
    label: String,
    #[prost(string, tag = "21")]
    id: String,
}
pub fn counters(file: &Path) -> rusqlite::Result<Vec<(String, [u64; 4])>> {
    let mut db = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(std::time::Duration::from_millis(75))?;
    let tx = db.transaction()?;
    let mut steps = tx.prepare(
        "SELECT metadata FROM steps WHERE step_type=15 AND status=3 AND metadata IS NOT NULL",
    )?;
    let mut models = tx
        .prepare("SELECT data FROM gen_metadata WHERE idx=?1")
        .ok();
    let mut result = Vec::new();
    let mut rows = steps.query([])?;
    while let Some(row) = rows.next()? {
        let bytes: Vec<u8> = row.get(0)?;
        let Ok(Step {
            counts: Some(c),
            origin,
        }) = Step::decode(bytes.as_slice())
        else {
            continue;
        };
        let mut id = String::new();
        if let Some(o) = origin {
            if o.source.len() == 36
                && !o
                    .source
                    .eq_ignore_ascii_case(file.file_stem().and_then(|s| s.to_str()).unwrap_or(""))
            {
                continue;
            }
            if let Some(m) = models
                .as_mut()
                .and_then(|q| q.query_row([o.idx], |row| row.get::<_, Vec<u8>>(0)).ok())
                .and_then(|b| Generation::decode(b.as_slice()).ok()?.model)
            {
                id = if m.id.is_empty() { m.label } else { m.id };
            }
        }
        let output = c
            .visible
            .map_or(c.output as u64, |x| x as u64 + c.reasoning as u64);
        let nums = [c.input as u64, output, c.read as u64, c.write as u64];
        if nums != [0; 4] {
            result.push((
                if id.is_empty() {
                    "Chưa rõ model".into()
                } else {
                    id
                },
                nums,
            ))
        }
    }
    Ok(result)
}

#[test]
fn sqlite_fixture() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("fixture.db");
    let db = Connection::open(&file).unwrap();
    db.execute_batch("CREATE TABLE steps(step_type INTEGER,status INTEGER,metadata BLOB); CREATE TABLE gen_metadata(idx INTEGER,data BLOB)").unwrap();
    let s = Step {
        counts: Some(Counts {
            input: 23,
            visible: Some(8),
            reasoning: 2,
            ..Default::default()
        }),
        origin: Some(Origin::default()),
    };
    db.execute("INSERT INTO steps VALUES(15,3,?1)", [s.encode_to_vec()])
        .unwrap();
    db.execute(
        "INSERT INTO gen_metadata VALUES(0,?1)",
        [Generation {
            model: Some(Model {
                id: "m1".into(),
                label: String::new(),
            }),
        }
        .encode_to_vec()],
    )
    .unwrap();
    assert_eq!(
        counters(&file).unwrap(),
        vec![("m1".into(), [23, 10, 0, 0])]
    );
}

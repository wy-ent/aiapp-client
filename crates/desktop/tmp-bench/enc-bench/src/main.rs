use std::time::Instant;

#[derive(serde::Serialize)]
struct Blob<'a> {
    text: &'a str,
}

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| "../chat_store.json".into());
    let raw = std::fs::read(&path).unwrap();
    println!("file bytes {}", raw.len());

    let t = Instant::now();
    let value: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    println!("parse(Value) {:?}", t.elapsed());

    let t = Instant::now();
    let s = serde_json::to_string(&value).unwrap();
    println!("encode(Value) {:?} -> {}", t.elapsed(), s.len());
    drop(s);

    // Raw string throughput: serialising a struct holding one big string.
    let t = Instant::now();
    let mut out = Vec::with_capacity(raw.len() + 1024);
    let mut n = 0usize;
    for _ in 0..10 {
        out.clear();
        let mut ser = serde_json::Serializer::new(&mut out);
        let total: usize = 0;
        let _ = total;
        serde::Serialize::serialize(&Blob { text: std::str::from_utf8(&raw).unwrap() }, &mut ser).unwrap();
        n = out.len();
    }
    println!("encode(one 14MB string) x10: {:?} (last {})", t.elapsed(), n);

    // Per-conversation encode time (the chunk size a sliced save would use).
    let projects = value.get("projects").and_then(|p| p.as_array()).unwrap();
    let mut per: Vec<(usize, std::time::Duration)> = Vec::new();
    for p in projects {
        for c in p.get("conversations").and_then(|c| c.as_array()).unwrap() {
            let t = Instant::now();
            let s = serde_json::to_string(c).unwrap();
            per.push((s.len(), t.elapsed()));
        }
    }
    per.sort_by_key(|x| std::cmp::Reverse(x.0));
    for (len, d) in per.iter().take(8) {
        println!("conv chunk {} bytes -> {:?}", len, d);
    }
    let total: std::time::Duration = per.iter().map(|x| x.1).sum();
    println!("sum of per-conversation encodes {:?} ({} convs)", total, per.len());
}

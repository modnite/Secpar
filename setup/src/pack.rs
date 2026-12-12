//! Build tool: `secpar-pack <secpar-setup.exe> <staged install folder> <output.exe>`.
//! Appends every file of the staged folder to the Setup program (see payload.rs).
#[allow(dead_code)]
mod payload;

use std::path::{Path, PathBuf};

fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> std::io::Result<()> {
    let mut items: Vec<_> = std::fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    items.sort_by_key(|e| e.file_name());
    for item in items {
        let path = item.path();
        if item.file_type()?.is_dir() {
            walk(root, &path, out)?;
        } else {
            let relative = path.strip_prefix(root).unwrap().to_string_lossy().replace('/', "\\");
            payload::safe_relative(&relative)?;
            out.push((relative, path));
        }
    }
    Ok(())
}

fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [program, stage, output] = args.as_slice() else {
        eprintln!("usage: secpar-pack <secpar-setup.exe> <staged install folder> <output.exe>");
        std::process::exit(2);
    };
    let program_bytes = std::fs::read(program)?;
    if payload::read(Path::new(program))?.is_some() {
        eprintln!("{program} already has files appended");
        std::process::exit(2);
    }
    let mut files = Vec::new();
    walk(Path::new(stage), Path::new(stage), &mut files)?;
    if !files.iter().any(|(p, _)| p == "secpar-desktop.exe") {
        eprintln!("{stage} has no secpar-desktop.exe");
        std::process::exit(2);
    }
    let entries: Vec<payload::Entry> = files
        .iter()
        .map(|(path, file)| Ok(payload::Entry { path: path.clone(), size: std::fs::metadata(file)?.len() }))
        .collect::<std::io::Result<_>>()?;
    let paths: Vec<PathBuf> = files.into_iter().map(|(_, p)| p).collect();
    let mut out = std::io::BufWriter::new(std::fs::File::create(output)?);
    payload::write_full(&mut out, &program_bytes, &entries, &paths)?;
    drop(out);
    // Read it back the way Setup will, so a bad pack never ships.
    let written = payload::read(Path::new(output))?.expect("payload just written");
    let mut seen = 0;
    payload::extract(Path::new(output), &written, Path::new("unused"), |_, bytes| { seen += bytes.len() as u64; Ok(()) }, |_| {})?;
    assert_eq!(seen, written.total(), "packed size differs");
    eprintln!(
        "secpar-pack: {} files, {} bytes -> {} bytes compressed",
        written.entries.len(),
        written.total(),
        written.data.1
    );
    Ok(())
}

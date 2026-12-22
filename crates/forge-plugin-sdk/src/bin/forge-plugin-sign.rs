use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

use forge_plugin_api::sign::{
    SIGNATURE_KEY, content_digest, decode_key_file, encode_key_file, generate_key, sha256_hex,
    sign_table, signer_of, verify_table,
};
use forge_plugin_api::{MANIFEST_FILE, SEAM, parse_manifest, validate};
use toml_edit::{DocumentMut, Item, Table, value};

const MAX_FILES: usize = 4000;
const MAX_BYTES: u64 = 64 * 1024 * 1024;
const USAGE: &str = "usage:\n  forge-plugin-sign keygen <key-file>\n  forge-plugin-sign sign <plugin-folder> --key <key-file>";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(message) => {
            println!("{message}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("forge-plugin-sign: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<String, String> {
    match args {
        [command, key_file] if command == "keygen" => keygen(Path::new(key_file)),
        [command, rest @ ..] if command == "sign" => {
            let mut folder = None;
            let mut key = None;
            let mut rest = rest.iter();
            while let Some(arg) = rest.next() {
                if arg == "--key" {
                    key = rest.next();
                } else if folder.is_none() {
                    folder = Some(arg);
                } else {
                    return Err(format!("unexpected argument {arg}\n{USAGE}"));
                }
            }
            match (folder, key) {
                (Some(folder), Some(key)) => sign(Path::new(folder), Path::new(key)),
                _ => Err(format!("sign needs a folder and --key <key-file>\n{USAGE}")),
            }
        }
        _ => Err(USAGE.to_owned()),
    }
}

fn private_file_options() -> fs::OpenOptions {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

fn keygen(path: &Path) -> Result<String, String> {
    let key = generate_key().map_err(|e| e.to_string())?;
    let signer = signer_of(&key).map_err(|e| e.to_string())?;
    let mut file = private_file_options().open(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            format!(
                "{} already exists; pick a new file name so a key is never overwritten",
                path.display()
            )
        } else {
            format!("could not create {}: {e}", path.display())
        }
    })?;
    file.write_all(encode_key_file(&key).as_bytes())
        .map_err(|e| format!("could not write {}: {e}", path.display()))?;
    Ok(format!(
        "wrote the private key to {}; keep it secret and out of any plugin folder\npublic key (share it so people can trust you): {signer}",
        path.display()
    ))
}

fn collect(root: &Path) -> Result<Vec<(String, String)>, String> {
    let mut files = Vec::new();
    let mut total = 0_u64;
    walk(root, root, &mut files, &mut total)?;
    Ok(files)
}

fn walk(
    root: &Path,
    dir: &Path,
    files: &mut Vec<(String, String)>,
    total: &mut u64,
) -> Result<(), String> {
    let entries =
        fs::read_dir(dir).map_err(|e| format!("could not read {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("could not read {}: {e}", dir.display()))?;
        let path = entry.path();
        let kind = entry
            .file_type()
            .map_err(|e| format!("could not inspect {}: {e}", path.display()))?;
        if kind.is_symlink() {
            return Err(format!(
                "{} is a link; ship the real file instead",
                path.display()
            ));
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if dir == root && (name == MANIFEST_FILE || name == format!("{MANIFEST_FILE}.tmp")) {
            continue;
        }
        if kind.is_dir() {
            if name != ".git" {
                walk(root, &path, files, total)?;
            }
            continue;
        }
        let bytes =
            fs::read(&path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
        *total += bytes.len() as u64;
        if files.len() >= MAX_FILES || *total > MAX_BYTES {
            return Err("the plugin has more than 4000 files or 64 MiB; trim it first".to_owned());
        }
        let rel = path
            .strip_prefix(root)
            .map_err(|e| e.to_string())?
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        files.push((rel, sha256_hex(&bytes)));
    }
    Ok(())
}

fn sign(folder: &Path, key_file: &Path) -> Result<String, String> {
    let key_text = fs::read_to_string(key_file)
        .map_err(|e| format!("could not read the key file {}: {e}", key_file.display()))?;
    let pkcs8 = decode_key_file(&key_text).map_err(|e| e.to_string())?;
    let manifest_path = folder.join(MANIFEST_FILE);
    let original = fs::read_to_string(&manifest_path)
        .map_err(|e| format!("could not read {}: {e}", manifest_path.display()))?;
    let files = collect(folder)?;
    let digest = content_digest(files.iter().cloned());

    let mut doc: DocumentMut = original
        .parse()
        .map_err(|e| format!("{MANIFEST_FILE} is not valid TOML: {e}"))?;
    doc.remove(SIGNATURE_KEY);
    doc["content_sha256"] = value(digest.clone());
    let unsigned = doc.to_string();
    let (manifest, table) = parse_manifest(unsigned.as_bytes()).map_err(|e| e.to_string())?;
    let target = manifest.run.targets.keys().next().map(String::as_str);
    validate(&manifest, SEAM, target).map_err(|e| e.to_string())?;

    let signature = sign_table(&pkcs8, &table).map_err(|e| e.to_string())?;
    let mut section = Table::new();
    section["signer"] = value(signature.signer.clone());
    section["value"] = value(signature.value);
    doc.insert(SIGNATURE_KEY, Item::Table(section));
    let signed = doc.to_string();

    let (written, written_table) = parse_manifest(signed.as_bytes()).map_err(|e| e.to_string())?;
    let declared = written
        .signature
        .as_ref()
        .ok_or("the signature did not land in the manifest")?;
    verify_table(&written_table, declared).map_err(|e| e.to_string())?;

    let temp = folder.join(format!("{MANIFEST_FILE}.tmp"));
    fs::write(&temp, signed.as_bytes())
        .map_err(|e| format!("could not write {}: {e}", temp.display()))?;
    fs::rename(&temp, &manifest_path)
        .map_err(|e| format!("could not replace {}: {e}", manifest_path.display()))?;
    Ok(format!(
        "signed {} {} as {}\ncontent_sha256 {digest} over {} files",
        manifest.name,
        manifest.version,
        signature.signer,
        files.len()
    ))
}

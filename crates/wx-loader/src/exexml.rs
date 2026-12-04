//! Install/uninstall the wxapi launch entry in each sim's exe.xml.

use std::path::{Path, PathBuf};

pub struct SimTarget {
    pub label: &'static str,
    pub package: &'static str,
}

pub const SIMS: &[SimTarget] = &[
    SimTarget {
        label: "MSFS 2020",
        package: "Microsoft.FlightSimulator_8wekyb3d8bbwe",
    },
    SimTarget {
        label: "MSFS 2024",
        package: "Microsoft.Limitless_8wekyb3d8bbwe",
    },
];

const NAME_TAG: &str = "<Name>wxapi</Name>";

pub fn exe_xml_path(package: &str) -> Option<PathBuf> {
    let local = std::env::var("LOCALAPPDATA").ok()?;
    Some(
        Path::new(&local)
            .join("Packages")
            .join(package)
            .join("LocalCache")
            .join("exe.xml"),
    )
}

pub fn install(path: &Path, loader_exe: &Path) -> Result<String, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    if text.contains(NAME_TAG) {
        return Ok("already installed".into());
    }
    let close = "</SimBase.Document>";
    let idx = text
        .rfind(close)
        .ok_or_else(|| format!("{} is missing {close}", path.display()))?;

    backup(path, &text)?;

    let block = entry_block(loader_exe);
    let mut out = String::with_capacity(text.len() + block.len());
    out.push_str(&text[..idx]);
    out.push_str(&block);
    out.push_str(&text[idx..]);

    std::fs::write(path, out).map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok("installed".into())
}

pub fn uninstall(path: &Path) -> Result<String, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(_) => return Ok("no exe.xml".into()),
    };
    if !text.contains(NAME_TAG) {
        return Ok("not present".into());
    }
    let open_tag = "<Launch.Addon>";
    let close_tag = "</Launch.Addon>";
    let name_at = text.find(NAME_TAG).unwrap();
    let tag_at = text[..name_at]
        .rfind(open_tag)
        .ok_or("malformed exe.xml: addon start not found")?;
    let start = text[..tag_at].rfind('\n').map(|i| i + 1).unwrap_or(tag_at);
    let end = text[name_at..]
        .find(close_tag)
        .map(|rel| name_at + rel + close_tag.len())
        .ok_or("malformed exe.xml: addon end not found")?;

    backup(path, &text)?;

    let mut out = String::with_capacity(text.len());
    out.push_str(&text[..start]);
    out.push_str(text[end..].trim_start_matches(['\r', '\n']));
    std::fs::write(path, out).map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok("removed".into())
}

fn entry_block(loader_exe: &Path) -> String {
    format!(
        "  <Launch.Addon>\r\n    \
         <Name>wxapi</Name>\r\n    \
         <Disabled>False</Disabled>\r\n    \
         <ManualLoad>False</ManualLoad>\r\n    \
         <Path>{}</Path>\r\n  \
         </Launch.Addon>\r\n",
        loader_exe.display()
    )
}

fn backup(path: &Path, text: &str) -> Result<(), String> {
    let bak = path.with_extension("xml.wxapi.bak");
    if !bak.exists() {
        std::fs::write(&bak, text).map_err(|e| format!("backup {}: {e}", bak.display()))?;
    }
    Ok(())
}

//! Named, data-only capture presets. No shell execution or arbitrary commands.
use anyhow::{bail, Context, Result};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target { Capture, Copy, Annotate, Ocr, Pin, Record, History, Color, Scroll }
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preset { pub target: Target, pub delay: u64 }
const BUILTINS: &[(&str, Target)] = &[
    ("capture",Target::Capture), ("copy",Target::Copy), ("annotate",Target::Annotate),
    ("ocr",Target::Ocr), ("pin",Target::Pin), ("record",Target::Record),
    ("history",Target::History), ("color",Target::Color), ("scroll",Target::Scroll),
];

pub fn config_path() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p|p.is_absolute()) {
        return Some(xdg.join("jushot/presets.conf"));
    }
    std::env::var_os("HOME").map(PathBuf::from).map(|p|p.join(".config/jushot/presets.conf"))
}

fn parse_spec(spec: &str) -> Result<Preset> {
    let mut words = spec.split_whitespace();
    let kind = words.next().context("preset action is missing")?;
    let target = BUILTINS.iter().find(|(name,_)|*name==kind).map(|(_,t)|*t)
        .with_context(||format!("unknown preset action '{kind}'"))?;
    let mut delay = 0;
    for option in words {
        let Some(value) = option.strip_prefix("delay=") else {bail!("unknown preset option '{option}'");};
        delay = value.parse::<u64>().context("invalid preset delay")?;
        if delay > 60 {bail!("preset delay must not exceed 60 seconds");}
    }
    if delay > 0 && !matches!(target,Target::Capture|Target::Copy|Target::Annotate|Target::Ocr|Target::Pin) {
        bail!("delay is only supported for screenshot presets");
    }
    Ok(Preset{target,delay})
}

pub fn resolve_from_text(name:&str, config: &str) -> Result<Preset> {
    // User names are restricted to simple identifiers, never filesystem paths
    // or command strings. Error early on missing or invalid named workflows.
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
        bail!("invalid preset name '{name}'");
    }
    for (idx,line) in config.lines().enumerate() {
        let line=line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {continue;}
        let (key,value)=line.split_once('=').with_context(||format!("presets.conf line {}: expected name = action",idx+1))?;
        if key.trim() == name {return parse_spec(value.trim()).with_context(||format!("presets.conf line {}",idx+1));}
    }
    let target = BUILTINS.iter().find(|(builtin,_)|*builtin==name).map(|(_,t)|*t)
        .with_context(||format!("unknown preset '{name}'"))?;
    Ok(Preset{target,delay:0})
}

pub fn resolve(name:&str) -> Result<Preset> {
    let config=match config_path(){Some(p) if p.exists()=>std::fs::read_to_string(&p).with_context(||format!("cannot read {}",p.display()))?,_=>String::new()};
    resolve_from_text(name,&config)
}

pub fn list() -> Result<String> {
    let mut result=String::from("Built-in presets: capture, copy, annotate, ocr, pin, record, history, color, scroll\n");
    if let Some(path)=config_path() {
        if path.is_file() {
            let content=std::fs::read_to_string(&path)?;
            result.push_str(&format!("Custom presets ({}):\n",path.display()));
            for (i,line) in content.lines().enumerate() {
                let line=line.split('#').next().unwrap_or("").trim();
                if line.is_empty(){continue;}
                let (name,spec)=line.split_once('=').with_context(||format!("invalid preset on line {}",i+1))?;
                parse_spec(spec.trim())?;
                result.push_str(&format!("  {} = {}\n",name.trim(),spec.trim()));
            }
        }
    }
    Ok(result)
}

#[cfg(test)] mod tests {
    use super::*;
    #[test] fn presets_parse_builtin_and_custom() {
        assert_eq!(resolve_from_text("copy","").unwrap(),Preset{target:Target::Copy,delay:0});
        assert_eq!(resolve_from_text("issue","issue = annotate delay=3").unwrap(),Preset{target:Target::Annotate,delay:3});
        assert!(resolve_from_text("issue","issue = record delay=3").is_err());
        assert!(resolve_from_text("issue","issue = delete-files").is_err());
        assert!(resolve_from_text("does-not-exist","").is_err());
    }
}

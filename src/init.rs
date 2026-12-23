use crate::Client;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const SKILL: &str = include_str!("../skill/SKILL.md");
const VERSION: &str = env!("CARGO_PKG_VERSION");
const VERSION_MARKER: &str = "<!-- galley-skill-version: ";
const VERSION_MARKER_END: &str = " -->";

#[derive(Debug, PartialEq, Eq)]
pub enum SkillOutcome {
    Installed,
    UpToDate,
    Updated { from: String },
    Exists { version: String },
}

#[derive(Debug, PartialEq, Eq)]
pub enum McpOutcome {
    Registered,
    Updated,
    AlreadyRegistered,
}

fn rendered_skill() -> String {
    SKILL.replace("{{VERSION}}", VERSION)
}

fn installed_version(text: &str) -> String {
    text.lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix(VERSION_MARKER)?
                .strip_suffix(VERSION_MARKER_END)
                .map(|v| v.trim().to_string())
        })
        .unwrap_or_else(|| "unknown".to_string())
}

pub fn install_skill(dest: &Path, force: bool) -> Result<SkillOutcome> {
    let content = rendered_skill();
    match std::fs::read_to_string(dest) {
        Ok(existing) if existing == content => Ok(SkillOutcome::UpToDate),
        Ok(existing) => {
            let from = installed_version(&existing);
            if force {
                std::fs::write(dest, &content)
                    .with_context(|| format!("writing {}", dest.display()))?;
                Ok(SkillOutcome::Updated { from })
            } else {
                Ok(SkillOutcome::Exists { version: from })
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("creating {}", parent.display()))?;
            }
            std::fs::write(dest, &content)
                .with_context(|| format!("writing {}", dest.display()))?;
            Ok(SkillOutcome::Installed)
        }
        Err(e) => Err(e).with_context(|| format!("reading {}", dest.display())),
    }
}

pub fn register_mcp(mcp_json: &Path, exe: &Path, dir: &Path, channels: bool) -> Result<McpOutcome> {
    let mut root = match std::fs::read_to_string(mcp_json) {
        Ok(text) => serde_json::from_str::<Value>(&text).with_context(|| {
            format!(
                "{} is not valid JSON; fix or remove it (galley did not modify it)",
                mcp_json.display()
            )
        })?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({"mcpServers": {}}),
        Err(e) => return Err(e).with_context(|| format!("reading {}", mcp_json.display())),
    };

    let exe = exe.to_str().context("executable path is not valid UTF-8")?;
    let dir = dir.to_str().context("workspace path is not valid UTF-8")?;
    let mut args = vec!["mcp"];
    if channels {
        args.push("--channels");
    }
    args.extend(["--dir", dir]);
    let entry = json!({"command": exe, "args": args});

    let Some(root_obj) = root.as_object_mut() else {
        bail!("{} must contain a JSON object", mcp_json.display());
    };
    let servers = root_obj
        .entry("mcpServers")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .with_context(|| format!("mcpServers in {} is not an object", mcp_json.display()))?;

    let outcome = match servers.get("galley") {
        Some(existing) if *existing == entry => return Ok(McpOutcome::AlreadyRegistered),
        Some(_) => McpOutcome::Updated,
        None => McpOutcome::Registered,
    };
    servers.insert("galley".to_string(), entry);

    let mut text = serde_json::to_string_pretty(&root)?;
    text.push('\n');
    std::fs::write(mcp_json, text).with_context(|| format!("writing {}", mcp_json.display()))?;
    Ok(outcome)
}

fn register_codex(config: &Path, exe: &Path, dir: &Path) -> Result<McpOutcome> {
    use toml_edit::{Array, DocumentMut, table, value};

    let mut doc = match std::fs::read_to_string(config) {
        Ok(text) => text
            .parse::<DocumentMut>()
            .with_context(|| format!("invalid TOML in {}", config.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => DocumentMut::new(),
        Err(e) => return Err(e).with_context(|| format!("reading {}", config.display())),
    };
    let servers = doc
        .entry("mcp_servers")
        .or_insert(table())
        .as_table_mut()
        .context("mcp_servers must be a table")?;
    let exists = servers.contains_key("galley");
    let server = servers
        .entry("galley")
        .or_insert(table())
        .as_table_like_mut()
        .context("mcp_servers.galley must be a table")?;
    if server.contains_key("url") {
        bail!(
            "mcp_servers.galley already defines a remote server in {}",
            config.display()
        );
    }

    let exe = exe.to_str().context("executable path is not valid UTF-8")?;
    let dir = dir.to_str().context("workspace path is not valid UTF-8")?;
    let args = ["mcp", "--client", "codex", "--dir", dir];
    if server.get("command").and_then(|v| v.as_str()) == Some(exe)
        && server
            .get("args")
            .and_then(|v| v.as_array())
            .is_some_and(|a| a.iter().map(|v| v.as_str()).eq(args.map(Some)))
    {
        return Ok(McpOutcome::AlreadyRegistered);
    }
    server.insert("command", value(exe));
    server.insert("args", value(Array::from_iter(args)));
    std::fs::create_dir_all(config.parent().context("missing config directory")?)?;
    std::fs::write(config, doc.to_string())
        .with_context(|| format!("writing {}", config.display()))?;
    Ok(if exists {
        McpOutcome::Updated
    } else {
        McpOutcome::Registered
    })
}

pub fn run(dir: &Path, user: bool, force: bool) -> Result<()> {
    run_for(dir, user, force, Client::Claude, false)
}

pub fn run_for(dir: &Path, user: bool, force: bool, client: Client, channels: bool) -> Result<()> {
    let dir = dir
        .canonicalize()
        .with_context(|| format!("workspace {} does not exist", dir.display()))?;

    let root = if user {
        PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?)
    } else {
        dir.clone()
    };
    let (skills, config, init) = match client {
        Client::Claude => (".claude/skills", ".mcp.json", "galley init"),
        Client::Codex => (
            ".agents/skills",
            ".codex/config.toml",
            "galley init --client codex",
        ),
    };
    let skill_dest = root.join(skills).join("galley/SKILL.md");

    match install_skill(&skill_dest, force)? {
        SkillOutcome::Installed => println!("installed skill at {}", skill_dest.display()),
        SkillOutcome::UpToDate => println!("skill up to date"),
        SkillOutcome::Updated { from } => println!("updated skill ({from} -> {VERSION})"),
        SkillOutcome::Exists { version } => println!(
            "skill exists (version {version}, this galley is {VERSION}); rerun with --force to update"
        ),
    }

    if user {
        let flag = if channels { " --channels" } else { "" };
        println!("Run `{init}{flag}` in each workspace to register the MCP server.");
        return Ok(());
    }

    let exe = std::env::current_exe()?.canonicalize()?;
    let path = dir.join(config);
    let outcome = match client {
        Client::Claude => register_mcp(&path, &exe, &dir, channels)?,
        Client::Codex => register_codex(&path, &exe, &dir)?,
    };
    match outcome {
        McpOutcome::Registered => println!("registered galley in {config}"),
        McpOutcome::AlreadyRegistered => println!("already registered in {config}"),
        McpOutcome::Updated => println!("updated galley entry in {config}"),
    }
    println!("Run `galley serve` from {}.", dir.display());
    match client {
        Client::Claude if channels => println!(
            "Launch `claude --dangerously-load-development-channels server:galley` there (Team/Enterprise orgs need channels enabled)."
        ),
        Client::Claude => println!(
            "Start Claude Code there and ask it to check Galley for unanswered comments. Claude checks on request."
        ),
        Client::Codex => println!(
            "Start Codex there in a trusted project and ask it to check Galley for unanswered comments. Codex checks on request."
        ),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = "/usr/local/bin/galley";

    fn skill_path(root: &Path) -> PathBuf {
        root.join(".claude/skills/galley/SKILL.md")
    }

    fn read_json(path: &Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn fresh_skill_install() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = skill_path(tmp.path());
        assert_eq!(
            install_skill(&dest, false).unwrap(),
            SkillOutcome::Installed
        );
        let written = std::fs::read_to_string(&dest).unwrap();
        assert_eq!(written, rendered_skill());
        assert!(written.contains(&format!("{VERSION_MARKER}{VERSION}{VERSION_MARKER_END}")));
        assert!(!written.contains("{{VERSION}}"));
    }

    #[test]
    fn second_skill_install_is_idempotent() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = skill_path(tmp.path());
        install_skill(&dest, false).unwrap();
        assert_eq!(install_skill(&dest, false).unwrap(), SkillOutcome::UpToDate);
    }

    #[test]
    fn older_skill_is_not_overwritten_without_force() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = skill_path(tmp.path());
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        let old = "<!-- galley-skill-version: 0.0.1 -->\nold skill\n";
        std::fs::write(&dest, old).unwrap();
        assert_eq!(
            install_skill(&dest, false).unwrap(),
            SkillOutcome::Exists {
                version: "0.0.1".to_string()
            }
        );
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), old);
    }

    #[test]
    fn older_skill_is_overwritten_with_force() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = skill_path(tmp.path());
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, "<!-- galley-skill-version: 0.0.1 -->\nold\n").unwrap();
        assert_eq!(
            install_skill(&dest, true).unwrap(),
            SkillOutcome::Updated {
                from: "0.0.1".to_string()
            }
        );
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), rendered_skill());
    }

    #[test]
    fn creates_mcp_json_when_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let mcp = tmp.path().join(".mcp.json");
        let ws = Path::new("/abs/workspace");
        assert_eq!(
            register_mcp(&mcp, Path::new(EXE), ws, false).unwrap(),
            McpOutcome::Registered
        );
        let v = read_json(&mcp);
        assert_eq!(v["mcpServers"]["galley"]["command"], EXE);
        assert_eq!(
            v["mcpServers"]["galley"]["args"],
            json!(["mcp", "--dir", "/abs/workspace"])
        );
        assert!(std::fs::read_to_string(&mcp).unwrap().ends_with("}\n"));
    }

    #[test]
    fn channels_flag_is_added_and_removed_on_rerun() {
        let tmp = tempfile::tempdir().unwrap();
        let mcp = tmp.path().join(".mcp.json");
        let ws = Path::new("/abs/workspace");
        register_mcp(&mcp, Path::new(EXE), ws, false).unwrap();
        assert_eq!(
            register_mcp(&mcp, Path::new(EXE), ws, true).unwrap(),
            McpOutcome::Updated
        );
        assert_eq!(
            read_json(&mcp)["mcpServers"]["galley"]["args"],
            json!(["mcp", "--channels", "--dir", "/abs/workspace"])
        );
        assert_eq!(
            register_mcp(&mcp, Path::new(EXE), ws, true).unwrap(),
            McpOutcome::AlreadyRegistered
        );
        assert_eq!(
            register_mcp(&mcp, Path::new(EXE), ws, false).unwrap(),
            McpOutcome::Updated
        );
    }

    #[test]
    fn preserves_other_servers_and_keys() {
        let tmp = tempfile::tempdir().unwrap();
        let mcp = tmp.path().join(".mcp.json");
        std::fs::write(
            &mcp,
            r#"{"mcpServers":{"other":{"command":"other-bin","args":[]}},"extra":true}"#,
        )
        .unwrap();
        assert_eq!(
            register_mcp(&mcp, Path::new(EXE), tmp.path(), false).unwrap(),
            McpOutcome::Registered
        );
        let v = read_json(&mcp);
        assert_eq!(v["mcpServers"]["other"]["command"], "other-bin");
        assert_eq!(v["extra"], true);
        assert_eq!(v["mcpServers"]["galley"]["command"], EXE);
    }

    #[test]
    fn invalid_mcp_json_is_an_error_and_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let mcp = tmp.path().join(".mcp.json");
        let broken = "{\"mcpServers\": {";
        std::fs::write(&mcp, broken).unwrap();
        assert!(register_mcp(&mcp, Path::new(EXE), tmp.path(), false).is_err());
        assert_eq!(std::fs::read_to_string(&mcp).unwrap(), broken);
    }

    #[test]
    fn already_registered_does_not_write() {
        let tmp = tempfile::tempdir().unwrap();
        let mcp = tmp.path().join(".mcp.json");
        let compact = format!(
            r#"{{"mcpServers":{{"galley":{{"command":"{EXE}","args":["mcp","--dir","{}"]}}}}}}"#,
            tmp.path().display()
        );
        std::fs::write(&mcp, &compact).unwrap();
        assert_eq!(
            register_mcp(&mcp, Path::new(EXE), tmp.path(), false).unwrap(),
            McpOutcome::AlreadyRegistered
        );
        assert_eq!(std::fs::read_to_string(&mcp).unwrap(), compact);
    }

    #[test]
    fn stale_galley_entry_is_updated() {
        let tmp = tempfile::tempdir().unwrap();
        let mcp = tmp.path().join(".mcp.json");
        std::fs::write(
            &mcp,
            r#"{"mcpServers":{"galley":{"command":"/old/galley","args":[]}}}"#,
        )
        .unwrap();
        assert_eq!(
            register_mcp(&mcp, Path::new(EXE), tmp.path(), false).unwrap(),
            McpOutcome::Updated
        );
        assert_eq!(read_json(&mcp)["mcpServers"]["galley"]["command"], EXE);
    }

    #[test]
    fn codex_updates_only_its_command_and_arguments() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config.toml");
        let original = "# keep this
[mcp_servers.other]
command = 'other'

[mcp_servers.galley]
command = 'old'
enabled = false
";
        std::fs::write(&config, original).unwrap();
        let dir = Path::new("/a \"quoted\" workspace");
        assert_eq!(
            register_codex(&config, Path::new(EXE), dir).unwrap(),
            McpOutcome::Updated
        );
        let saved = std::fs::read_to_string(&config).unwrap();
        assert!(saved.starts_with("# keep this"));
        let doc = saved.parse::<toml_edit::DocumentMut>().unwrap();
        let servers = &doc["mcp_servers"];
        assert_eq!(servers["other"]["command"].as_str(), Some("other"));
        assert_eq!(servers["galley"]["enabled"].as_bool(), Some(false));
        assert_eq!(servers["galley"]["command"].as_str(), Some(EXE));
        let args = servers["galley"]["args"].as_array().unwrap();
        assert_eq!(
            args.iter().map(|v| v.as_str().unwrap()).collect::<Vec<_>>(),
            ["mcp", "--client", "codex", "--dir", dir.to_str().unwrap()]
        );
        assert_eq!(
            register_codex(&config, Path::new(EXE), dir).unwrap(),
            McpOutcome::AlreadyRegistered
        );
        assert_eq!(std::fs::read_to_string(&config).unwrap(), saved);
    }

    #[test]
    fn codex_leaves_invalid_or_incompatible_configs_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config.toml");
        for text in [
            "[invalid",
            "mcp_servers = 42",
            "[mcp_servers.galley]
url='https://example.org'",
        ] {
            std::fs::write(&config, text).unwrap();
            assert!(register_codex(&config, Path::new(EXE), tmp.path()).is_err());
            assert_eq!(std::fs::read_to_string(&config).unwrap(), text);
        }
    }
}

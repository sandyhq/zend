//! Load the existing Zend delegation tools into this Pi process only.
use crate::{HarnessError, process::Command, scratch::ScratchDir};

/// The bridge extension reads its server from this variable.
const CONFIG_ENV: &str = "ZEND_PI_MCP";

pub(super) fn configure(
    cmd: &mut Command,
    config: &zend_proto::McpServer,
) -> Result<ScratchDir, HarnessError> {
    let scratch = ScratchDir::new("pi-mcp")?;
    let extension = scratch.path().join("zend-mcp.mjs");
    std::fs::write(&extension, include_str!("mcp.mjs"))?;
    cmd.arg("--extension").arg(extension).env(
        CONFIG_ENV,
        serde_json::to_string(config).expect("serializable MCP config"),
    );
    Ok(scratch)
}

/// [`configure`] for Zend's own server plus the plugins' native servers
/// ([`zend_proto::RunRequest::extra_mcp`]). The bridge drives one server
/// per extension, so each extra gets its own copy reading its own variable
/// (`ZEND_PI_MCP_1`, …). `None` when there is no server at all.
pub(super) fn configure_all(
    cmd: &mut Command,
    mcp: Option<&zend_proto::McpServer>,
    extras: &[zend_proto::McpServer],
) -> Result<Option<ScratchDir>, HarnessError> {
    let mut servers = mcp.into_iter().chain(extras);
    let Some(first) = servers.next() else {
        return Ok(None);
    };
    let scratch = configure(cmd, first)?;
    for (index, config) in servers.enumerate().map(|(i, c)| (i + 1, c)) {
        let var = format!("{CONFIG_ENV}_{index}");
        let source = include_str!("mcp.mjs").replace(
            &format!("process.env.{CONFIG_ENV}"),
            &format!("process.env.{var}"),
        );
        let extension = scratch.path().join(format!("zend-mcp-{index}.mjs"));
        std::fs::write(&extension, source)?;
        cmd.arg("--extension").arg(extension).env(
            var,
            serde_json::to_string(config).expect("serializable MCP config"),
        );
    }
    Ok(Some(scratch))
}

/// A hidden fork's extensions ([`zend_proto::HiddenRun`]): the guard first
/// (every tool call refused before it runs), then Zend's tools from the
/// caller's snapshot file (no server process, no token: `ZEND_PI_MCP`
/// names only the file), then one bridge per plugin server in hidden mode
/// (it lists the tools and stops the server before the first prompt).
pub(super) fn configure_hidden(
    cmd: &mut Command,
    run: &zend_proto::HiddenRun,
    extras: &[zend_proto::McpServer],
) -> Result<ScratchDir, HarnessError> {
    // In the run's scope: the startup sweep that removes a killed engine's
    // scopes removes these files too.
    let scratch = ScratchDir::new_in(std::path::Path::new(&run.scope), "pi-hidden")?;
    let guard = scratch.path().join("zend-guard.mjs");
    std::fs::write(&guard, include_str!("guard.mjs"))?;
    cmd.arg("--extension").arg(guard);
    let mut configs: Vec<serde_json::Value> = Vec::new();
    if let Some(file) = &run.zend_tools {
        configs.push(serde_json::json!({ "snapshot": file }));
    }
    for extra in extras {
        let mut config = serde_json::to_value(extra).expect("serializable MCP config");
        config["hidden"] = serde_json::Value::Bool(true);
        configs.push(config);
    }
    for (index, config) in configs.iter().enumerate() {
        let (var, name) = match index {
            0 => (CONFIG_ENV.to_string(), "zend-mcp.mjs".to_string()),
            n => (format!("{CONFIG_ENV}_{n}"), format!("zend-mcp-{n}.mjs")),
        };
        let source = include_str!("mcp.mjs").replace(
            &format!("process.env.{CONFIG_ENV})"),
            &format!("process.env.{var})"),
        );
        let extension = scratch.path().join(name);
        std::fs::write(&extension, source)?;
        cmd.arg("--extension")
            .arg(extension)
            .env(var, config.to_string());
    }
    Ok(scratch)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn configure_all_loads_one_bridge_per_plugin_server() {
        assert!(
            include_str!("mcp.mjs").contains("process.env.ZEND_PI_MCP)"),
            "the bridge reads its config from ZEND_PI_MCP"
        );
        let zend = zend_proto::McpServer {
            name: "zend".into(),
            command: "/opt/zend/zend".into(),
            args: vec!["mcp".into()],
            env: Default::default(),
            http: None,
        };
        let extra = zend_proto::McpServer {
            name: "plugin-focus".into(),
            command: "/data/plugins/.loaded/focus/0123/bin/server".into(),
            args: vec![],
            env: Default::default(),
            http: None,
        };
        let mut cmd = Command::new("pi");
        let scratch = configure_all(&mut cmd, Some(&zend), std::slice::from_ref(&extra))
            .unwrap()
            .expect("two servers");
        let args: Vec<String> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args.iter().filter(|a| *a == "--extension").count(), 2);
        let envs: std::collections::HashMap<String, String> = cmd
            .as_std()
            .get_envs()
            .filter_map(|(k, v)| {
                Some((
                    k.to_string_lossy().into_owned(),
                    v?.to_string_lossy().into_owned(),
                ))
            })
            .collect();
        let first: zend_proto::McpServer = serde_json::from_str(&envs["ZEND_PI_MCP"]).unwrap();
        assert_eq!(first, zend);
        let second: zend_proto::McpServer = serde_json::from_str(&envs["ZEND_PI_MCP_1"]).unwrap();
        assert_eq!(second, extra);
        let copy = std::fs::read_to_string(scratch.path().join("zend-mcp-1.mjs")).unwrap();
        assert!(copy.contains("process.env.ZEND_PI_MCP_1)"));
        assert!(!copy.contains("process.env.ZEND_PI_MCP)"));

        let mut bare = Command::new("pi");
        assert!(configure_all(&mut bare, None, &[]).unwrap().is_none());
        assert_eq!(bare.as_std().get_args().count(), 0);
    }
}

//! In-process workbench commands for the native desktop host.
//!
//! `desktop/` is excluded from the root workspace. It opens
//! [`memora_runtime::MemoraService`] and dispatches runtime `Command` JSON
//! through [`memora_runtime::WorkbenchHandle`]. The browser workbench still
//! speaks `POST /api`; the desktop UI does not.
//!
//! MCP clients use stdio (`memora mcp` or the desktop `mcp` subcommand) and do
//! not call this module. Opening the current session in an external browser
//! still needs a loopback HTTP URL; that adapter shares the same handle.
use memora_runtime::WorkbenchHandle;
use serde_json::Value;

fn wording(message: &str) -> String {
    if message == "no searchable words" {
        "请输入文字或数字作为关键词。".into()
    } else if message == "Invalid request" {
        "工作台返回的内容无法读取".into()
    } else {
        message.to_string()
    }
}

pub fn post(host: &WorkbenchHandle, project: i64, body: &Value) -> Result<Value, String> {
    host.dispatch_json(body, Some(project))
        .map_err(|error| wording(&error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use memora_runtime::MemoraService;
    use serde_json::json;

    #[test]
    fn command_errors_keep_the_browser_wording() {
        assert!(wording("no searchable words").contains("关键词"));
        assert!(wording("Invalid request").contains("无法读取"));
        assert_eq!(wording("请先选择一个项目"), "请先选择一个项目");
    }

    #[test]
    fn desktop_commands_run_in_process() {
        let home = tempfile::tempdir().unwrap();
        let host =
            MemoraService::open_workbench(home.path().join("center.sqlite3"), home.path(), None)
                .unwrap();
        let catalog = post(&host, 0, &json!({"op": "projects"})).unwrap();
        assert!(catalog["projects"].is_array());
        let invalid = post(&host, 0, &json!({"op": "not_a_command"})).unwrap_err();
        assert!(invalid.contains("无法读取"));
    }
}

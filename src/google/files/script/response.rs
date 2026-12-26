// The SDK maps every row before returning control to the command. In
// particular, put replaces the whole project and must not treat a failed
// read as an empty project.
use super::*;
use crate::google::response::{present, rows};

fn failure(action: &str, Error(_, msg): Error) -> Error {
    Error("API_ERROR", format!("Failed to {action}: {msg}"))
}

pub(super) fn project_id(data: &Value, action: &str) -> Result<String> {
    present(data, "data.scriptId").map_err(|e| failure(action, e))?;
    workspace::required(&data["scriptId"], "script ID", action)?;
    Ok(js_field(data, "scriptId"))
}

pub(super) fn projects(data: &Value) -> Result<&[Value]> {
    const ACTION: &str = "list script projects";
    let files = rows(
        data,
        "files",
        r#"(await this.drive.files.list({
        pageSize: Math.min(limit, 100),
        q,
        fields: "files(id,name,parents,modifiedTime)",
        orderBy: "modifiedTime desc"
      })).data.files"#,
        r#"(file) => ({
        scriptId: required(file.id, "ID in Google response"),
        title: file.name || "Untitled",
        parentId: file.parents?.[0],
        modifiedTime: file.modifiedTime || void 0
      })"#,
    )
    .map_err(|e| failure(ACTION, e))?;
    for file in files {
        present(file, "file.id").map_err(|e| failure(ACTION, e))?;
        workspace::required(&file["id"], "ID", ACTION)?;
    }
    Ok(files)
}

pub(super) enum Content {
    Read,
    Write,
}
impl Content {
    pub(super) fn action(&self) -> &'static str {
        match self {
            Self::Read => "get script content",
            Self::Write => "update script content",
        }
    }
    pub(super) fn files(&self, data: &Value) -> Result<Vec<Value>> {
        let expr = match self {
            Self::Read => "(await this.script.projects.getContent({ scriptId })).data.files",
            Self::Write => {
                "(await this.script.projects.updateContent({
        scriptId,
        requestBody: {
          files: files.map((f) => ({ name: f.name, type: f.type, source: f.source }))
        }
      })).data.files"
            }
        };
        let failed = |e| failure(self.action(), e);
        let files = rows(
            data,
            "files",
            expr,
            r#"(f) => ({
        name: f.name || "",
        type: f.type || "SERVER_JS",
        source: f.source || ""
      })"#,
        )
        .map_err(failed)?;
        files
            .iter()
            .map(|file| {
                present(file, "f.name").map_err(failed)?;
                // Strip server metadata and preserve the original values of
                // untouched files when sending a replacement project.
                let field = |key: &str, default: &str| {
                    if js_truthy(&file[key]) {
                        file[key].clone()
                    } else {
                        Value::from(default)
                    }
                };
                Ok(json!({
                    "name": field("name", ""),
                    "type": field("type", "SERVER_JS"),
                    "source": field("source", ""),
                }))
            })
            .collect()
    }
}

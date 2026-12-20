// A project's sheets, pages and dataset pointers through the server's API,
// and the brief of a doc or a sheet, so a machine with no store reads and
// writes them on the ag server. The wire types are shared with the server,
// which answers with them.

use super::{Remote, doc_path, scope_path};
use crate::datasets::{Dataset, Entry, Pointers};
use crate::docs::{AttachFile, Route, check_part};
use crate::pages::PageFile;
use crate::{Error, Result};
use base64::Engine;
use serde::{Deserialize, Serialize};

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SheetEntry {
    pub name: String,
    pub title: String,
    pub tabs: Vec<String>,
    // Empty from a server older than tags on sheets.
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct SheetList {
    pub sheets: Vec<SheetEntry>,
    // Entries the server could not read, so a short list is never taken
    // for a whole one.
    #[serde(default)]
    pub unreadable: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TabText {
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageEntry {
    pub name: String,
    pub bytes: u64,
    // Empty from a server older than tags on pages.
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct PageList {
    pub pages: Vec<PageEntry>,
    #[serde(default)]
    pub unreadable: Vec<String>,
}

// One file of a page, its bytes in standard base64, since a page may hold
// pictures and other files that are not text.
#[derive(Debug, Serialize, Deserialize)]
pub struct PageUploadFile {
    pub path: String,
    pub content: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PageUpload {
    pub files: Vec<PageUploadFile>,
}

impl PageUpload {
    pub fn of(files: &[PageFile]) -> PageUpload {
        PageUpload {
            files: files
                .iter()
                .map(|f| PageUploadFile {
                    path: f.path.clone(),
                    content: B64.encode(&f.bytes),
                })
                .collect(),
        }
    }

    pub fn files(self) -> Result<Vec<PageFile>> {
        self.files
            .into_iter()
            .map(|f| {
                let bytes = B64.decode(f.content.as_bytes()).map_err(|e| {
                    Error::invalid(format!("{:?} is not sent as base64: {e}", f.path))
                })?;
                Ok(PageFile {
                    path: f.path,
                    bytes,
                })
            })
            .collect()
    }
}

// What the server wrote of an attach: each file's path in the doc's
// folder, its size, whether it changed, and its address on the server.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct DocFilesWritten {
    pub files: Vec<DocFileWritten>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocFileWritten {
    pub path: String,
    pub bytes: u64,
    pub changed: bool,
    pub url: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct DatasetList {
    pub datasets: Vec<Entry>,
    // The names of pointers that do not read, such as one left broken by
    // hand.
    #[serde(default)]
    pub unreadable: Vec<String>,
}

// A read of one pointer: none when the project has no pointer of that name,
// which differs from a project the server does not have.
#[derive(Debug, Serialize, Deserialize)]
pub struct DatasetFound {
    pub dataset: Option<Dataset>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct BriefLines {
    pub lines: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    // The doc's or sheet's web path as stored; an older server sends none.
    #[serde(default)]
    pub path: Option<String>,
}

fn kind_path(project: &str, kind: &str, name: Option<&str>) -> Result<String> {
    let scope = scope_path(Some(project))?;
    Ok(match name {
        Some(name) => {
            check_part(name)?;
            format!("{scope}/{kind}/{name}")
        }
        None => format!("{scope}/{kind}"),
    })
}

fn tab_path(project: &str, sheet: &str, tab: &str) -> Result<String> {
    check_part(tab)?;
    Ok(format!(
        "{}/tabs/{tab}",
        kind_path(project, "sheets", Some(sheet))?
    ))
}

impl Remote {
    pub fn sheets(&self, project: &str) -> Result<SheetList> {
        self.get(&kind_path(project, "sheets", None)?)
    }

    pub fn sheet_tab(&self, project: &str, sheet: &str, tab: &str) -> Result<String> {
        let read: TabText = self.get(&tab_path(project, sheet, tab)?)?;
        Ok(read.text)
    }

    // Writes one tab whole, and adds it to the sheet when it is new.
    pub fn put_sheet_tab(&self, project: &str, sheet: &str, tab: &str, text: &str) -> Result<()> {
        let _: Option<serde_json::Value> = self.send(
            "PUT",
            &tab_path(project, sheet, tab)?,
            &TabText {
                text: text.to_string(),
            },
        )?;
        Ok(())
    }

    pub fn pages(&self, project: &str) -> Result<PageList> {
        self.get(&kind_path(project, "pages", None)?)
    }

    // Replaces a page whole with these files.
    pub fn put_page(&self, project: &str, name: &str, files: &[PageFile]) -> Result<PageEntry> {
        self.send(
            "PUT",
            &kind_path(project, "pages", Some(name))?,
            &PageUpload::of(files),
        )
    }

    // Puts files into a doc's folder beside its text, such as the images
    // its text links. A file of the same path is replaced.
    pub fn attach_doc_files(
        &self,
        project: Option<&str>,
        doc: &str,
        files: &[AttachFile],
    ) -> Result<DocFilesWritten> {
        self.send(
            "PUT",
            &format!("{}/files", doc_path(project, doc)?),
            &PageUpload::of(files),
        )
    }

    pub fn datasets(&self, project: &str) -> Result<DatasetList> {
        self.get(&kind_path(project, "datasets", None)?)
    }

    pub fn dataset(&self, project: &str, name: &str) -> Result<Option<Dataset>> {
        let found: DatasetFound = self.get(&kind_path(project, "datasets", Some(name))?)?;
        Ok(found.dataset.map(|d| Dataset {
            name: name.to_string(),
            ..d
        }))
    }

    pub fn put_dataset(&self, project: &str, d: &Dataset) -> Result<()> {
        let _: Option<serde_json::Value> =
            self.send("PUT", &kind_path(project, "datasets", Some(&d.name))?, d)?;
        Ok(())
    }

    // The brief of a doc or a sheet, as the server words it for a machine
    // that has none of its files. The address is the machine's to add.
    pub fn brief(&self, route: &Route) -> Result<BriefLines> {
        let path = match route {
            Route::Doc { project, name } => {
                check_part(name)?;
                format!("{}/docs/{name}/brief", scope_path(project.as_deref())?)
            }
            Route::Sheet { project, name } => {
                format!("{}/brief", kind_path(project, "sheets", Some(name))?)
            }
            other => {
                return Err(Error::invalid(format!(
                    "{} is not the address of a doc or a sheet",
                    other.path()
                )));
            }
        };
        self.get(&path)
    }
}

// On a machine with a server, the pointers are the server's, and the kept
// copy records this machine by the name it has there.
impl Pointers for Remote {
    fn pointer(&self, project: &str, name: &str) -> Result<Option<Dataset>> {
        self.dataset(project, name)
    }

    fn save_pointer(&self, project: &str, d: &Dataset) -> Result<()> {
        self.put_dataset(project, d)
    }

    fn machine(&self) -> Result<String> {
        Ok(self.machine.clone())
    }
}

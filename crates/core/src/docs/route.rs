use super::check_part;
use crate::{Error, Result};

// One page of the web view, from its path or from a full address that a
// user pasted. Each name must be a plain path part, so a route never
// reaches outside the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    Home,
    Search,
    UiFeedback,
    Project(String),
    Doc {
        project: Option<String>,
        name: String,
    },
    Sheet {
        project: String,
        name: String,
    },
}

impl Route {
    // Drops the scheme, the host, a query, a fragment and one trailing slash.
    pub fn parse(input: &str) -> Result<Route> {
        let input = input.trim();
        let refused = |why: String| Error::invalid(format!("{input:?} {why}"));
        let cut = input.find(['?', '#']).map_or(input, |at| &input[..at]);
        let path = match cut.split_once("://") {
            Some((scheme, rest))
                if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") =>
            {
                rest.find('/').map_or("/", |at| &rest[at..])
            }
            Some(_) => return Err(refused("is not an http or https address".to_string())),
            None if cut.starts_with('/') && !cut.starts_with("//") => cut,
            None => {
                return Err(refused(
                    "is not a web path or address: give one such as /p/<project>/docs/<doc>"
                        .to_string(),
                ));
            }
        };
        let path = match path.strip_suffix('/') {
            Some(rest) if !rest.is_empty() => rest,
            _ => path,
        };
        if path == "/" {
            return Ok(Route::Home);
        }
        let parts: Vec<&str> = path[1..].split('/').collect();
        for part in &parts {
            check_part(part)
                .map_err(|_| refused(format!("holds {part:?}, which is not a valid name")))?;
        }
        let owned = |s: &str| s.to_string();
        match parts.as_slice() {
            ["search"] => Ok(Route::Search),
            ["ui-feedback"] => Ok(Route::UiFeedback),
            ["p", p] => Ok(Route::Project(owned(p))),
            ["u", "docs", d] => Ok(Route::Doc {
                project: None,
                name: owned(d),
            }),
            ["p", p, "docs", d] => Ok(Route::Doc {
                project: Some(owned(p)),
                name: owned(d),
            }),
            ["p", p, "sheets", s] => Ok(Route::Sheet {
                project: owned(p),
                name: owned(s),
            }),
            _ => Err(refused(format!("names no page of the web view: {path}"))),
        }
    }

    pub fn path(&self) -> String {
        match self {
            Route::Home => "/".to_string(),
            Route::Search => "/search".to_string(),
            Route::UiFeedback => "/ui-feedback".to_string(),
            Route::Project(p) => format!("/p/{p}"),
            Route::Doc {
                project: Some(p),
                name,
            } => format!("/p/{p}/docs/{name}"),
            Route::Doc {
                project: None,
                name,
            } => format!("/u/docs/{name}"),
            Route::Sheet { project, name } => format!("/p/{project}/sheets/{name}"),
        }
    }
}

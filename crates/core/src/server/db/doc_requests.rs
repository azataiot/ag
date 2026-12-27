// Doc requests: an agent asks a person to approve one thing in a doc, such
// as the plan itself, a spec or a decision record beside it. Each request
// names the files it means and waits as a `doc` approval until a person
// answers it on the doc's page, or it is taken back. It never lapses.
//
// The row keeps the question and its state. The yes itself is a round in the
// doc's comments, which names the request and the hash of each file: the
// server writes that round first and settles the request here after it.

use super::approvals::{ApprovalKind, ApprovalState};
use super::{Db, Level, now, sql};
use crate::docs::Scope;
use crate::server::Actor;
use crate::{Error, Result};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

const MAX_LABEL: usize = 80;
const MAX_WHY: usize = 2_000;
const MAX_FILES: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestFile {
    // `index.md` is the doc's own text.
    pub path: String,
    // The hash of the file when the agent asked.
    pub asked: String,
    // The hash the person answered for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocRequest {
    pub id: i64,
    // The project of the doc. A doc in the user scope has none, and this is
    // empty: its question belongs to the person whose agent asked.
    pub project: String,
    // Whether the doc is in the user scope.
    #[serde(default)]
    pub user: bool,
    pub doc: String,
    // The thing to approve, such as "plan" or "storage decision".
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub why: String,
    pub files: Vec<RequestFile>,
    pub asked_by: String,
    pub person: String,
    pub session: String,
    pub state: ApprovalState,
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    // Why the question ended with no answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed: Option<String>,
}

impl DocRequest {
    pub fn question(&self) -> String {
        format!("Do you approve this {}?", self.label)
    }

    pub fn scope(&self) -> Scope<'_> {
        if self.user {
            Scope::User
        } else {
            Scope::Project(&self.project)
        }
    }

    pub fn is_open(&self) -> bool {
        self.state == ApprovalState::Pending
    }

    pub fn names(&self, path: &str) -> bool {
        self.files.iter().any(|f| f.path == path)
    }

    // The address of the doc's page, below the server's own.
    pub fn page(&self) -> String {
        format!("{}/{}", self.scope().web_path(), self.doc)
    }

    // What the event log calls this question.
    fn target(&self) -> String {
        let queue = if self.user { "user" } else { &self.project };
        format!("{queue}#a{}", self.id)
    }

    pub fn outcome(&self) -> &'static str {
        match self.state {
            ApprovalState::Pending => "waiting",
            ApprovalState::Approved | ApprovalState::Used => "approved",
            ApprovalState::Denied => "sent back",
            ApprovalState::Expired => "closed",
        }
    }
}

// What an agent asks for: files of one doc, each with its hash now.
#[derive(Debug, Clone, Default)]
pub struct NewDocRequest {
    pub doc: String,
    pub label: String,
    pub why: String,
    pub files: Vec<(String, String)>,
}

fn scope_name(user: bool) -> &'static str {
    if user { "user" } else { "project" }
}

fn check_label(label: &str) -> Result<()> {
    if label.is_empty() || label.len() > MAX_LABEL || label.contains(char::is_control) {
        return Err(Error::invalid(format!(
            "the thing to approve takes one line of at most {MAX_LABEL} bytes, such as \"storage decision\""
        )));
    }
    Ok(())
}

fn no_request(id: i64) -> Error {
    Error::not_found(format!("approval {id} asks about no doc"))
}

impl Db {
    // An agent session asks a person to approve files of a doc: of `project`,
    // or of the user scope when that is None. The caller has checked the doc,
    // its files and that no yes on them holds. Asking again for the same
    // files, from any session, updates the question that is still open.
    pub fn ask_doc_request(
        &self,
        by: &Actor,
        project: Option<&str>,
        ask: &NewDocRequest,
    ) -> Result<DocRequest> {
        let Some(session) = by.session_id() else {
            return Err(Error::invalid(
                "only an agent session asks for approval of a doc: a person answers on its page",
            ));
        };
        crate::docs::check_part(&ask.doc)?;
        let label = ask.label.trim();
        check_label(label)?;
        let why = ask.why.trim();
        if [label, why].into_iter().any(crate::docs::shows_nothing) {
            return Err(Error::invalid(
                "a question has only characters that a person can see: take out the zero-width, direction and tag characters",
            ));
        }
        if why.len() > MAX_WHY || why.chars().any(|c| c.is_control() && c != '\n') {
            return Err(Error::invalid(format!(
                "the reason for a request takes at most {MAX_WHY} bytes of text"
            )));
        }
        let mut files = ask.files.clone();
        files.sort();
        files.dedup_by(|a, b| a.0 == b.0);
        if files.is_empty() || files.len() > MAX_FILES {
            return Err(Error::invalid(format!(
                "a request names between 1 and {MAX_FILES} files of the doc"
            )));
        }
        if let Some(project) = project {
            crate::docs::check_part(project)?;
            self.check_access(by, project, Level::Write)?;
        }
        let queue = project.unwrap_or_default();

        let mut open = None;
        for request in self.doc_requests(project, &ask.doc)? {
            let same = request.is_open()
                && request
                    .files
                    .iter()
                    .map(|f| &f.path)
                    .eq(files.iter().map(|f| &f.0));
            // The question about a doc in the user scope is its person's alone.
            if same && (project.is_some() || self.approval_person_id(request.id)? == by.person_id) {
                open = Some(request.id);
            }
        }
        let subject = format!("{label} of {}", ask.doc);
        let at = now();
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        let id = match open {
            Some(id) => {
                tx.execute(
                    "UPDATE approvals SET subject = ?2, details = ?3, person_id = ?4,
                     session_id = ?5, asked_by = ?6, created_at = ?7 WHERE id = ?1",
                    params![id, subject, why, by.person_id, session, by.to_string(), at],
                )
                .map_err(sql)?;
                tx.execute(
                    "UPDATE doc_requests SET label = ?2 WHERE approval_id = ?1",
                    params![id, label],
                )
                .map_err(sql)?;
                id
            }
            None => {
                tx.execute(
                    "INSERT INTO approvals (project, kind, subject, details, person_id,
                     session_id, asked_by, state, created_at, expires_at)
                     VALUES (?1, 'doc', ?2, ?3, ?4, ?5, ?6, 'pending', ?7, ?8)",
                    params![
                        queue,
                        subject,
                        why,
                        by.person_id,
                        session,
                        by.to_string(),
                        at,
                        i64::MAX
                    ],
                )
                .map_err(sql)?;
                let id = tx.last_insert_rowid();
                tx.execute(
                    "INSERT INTO doc_requests (approval_id, scope, doc, label)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![id, scope_name(project.is_none()), ask.doc, label],
                )
                .map_err(sql)?;
                id
            }
        };
        for (path, sha) in &files {
            tx.execute(
                "INSERT INTO doc_request_files (approval_id, path, asked_sha) VALUES (?1, ?2, ?3)
                 ON CONFLICT (approval_id, path) DO UPDATE SET asked_sha = excluded.asked_sha",
                params![id, path, sha],
            )
            .map_err(sql)?;
        }
        tx.commit().map_err(sql)?;
        let request = self.doc_request(id)?;
        self.record(by, "approval.ask", &request.target(), None)?;
        Ok(request)
    }

    // The request that a `doc` approval holds.
    pub fn doc_request(&self, id: i64) -> Result<DocRequest> {
        let approval = self.approval(id)?;
        if approval.kind != ApprovalKind::Doc {
            return Err(no_request(id));
        }
        let (scope, doc, label, closed): (String, String, String, Option<String>) = self
            .conn
            .query_row(
                "SELECT scope, doc, label, closed_why FROM doc_requests WHERE approval_id = ?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()
            .map_err(sql)?
            .ok_or_else(|| no_request(id))?;
        let mut stmt = self
            .conn
            .prepare(
                "SELECT path, asked_sha, decided_sha FROM doc_request_files
                 WHERE approval_id = ?1 ORDER BY path",
            )
            .map_err(sql)?;
        let files = stmt
            .query_map([id], |row| {
                Ok(RequestFile {
                    path: row.get(0)?,
                    asked: row.get(1)?,
                    decided: row.get(2)?,
                })
            })
            .map_err(sql)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sql)?;
        Ok(DocRequest {
            id,
            project: approval.project,
            user: scope == "user",
            doc,
            label,
            why: approval.details,
            files,
            asked_by: approval.asked_by,
            person: approval.person,
            session: approval.session,
            state: approval.state,
            created_at: approval.created_at,
            decided_by: approval.decided_by,
            decided_at: approval.decided_at,
            note: approval.note,
            closed,
        })
    }

    // Every request on one doc, the oldest first: of a project, or of the
    // user scope when `project` is None.
    pub fn doc_requests(&self, project: Option<&str>, doc: &str) -> Result<Vec<DocRequest>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT d.approval_id FROM doc_requests d JOIN approvals a ON a.id = d.approval_id
                 WHERE d.doc = ?1 AND d.scope = ?2 AND (?3 IS NULL OR a.project = ?3)
                 ORDER BY d.approval_id",
            )
            .map_err(sql)?;
        let ids = stmt
            .query_map(
                params![doc, scope_name(project.is_none()), project],
                |row| row.get::<_, i64>(0),
            )
            .map_err(sql)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sql)?;
        ids.into_iter().map(|id| self.doc_request(id)).collect()
    }

    // Whether this person may answer the request, whatever its state.
    pub fn check_may_answer(&self, by: &Actor, id: i64) -> Result<()> {
        if by.agent.is_some() {
            return Err(Error::permission(
                "an agent never approves a doc: a person does, on the doc's page",
            ));
        }
        let approval = self.approval(id)?;
        if approval.kind != ApprovalKind::Doc {
            return Err(no_request(id));
        }
        self.check_may_decide(by, &approval)
    }

    // Records a person's answer, after the server wrote its round. `files`
    // are the paths, in order, and the hashes they answered for.
    pub fn settle_doc_request(
        &self,
        by: &Actor,
        id: i64,
        yes: bool,
        note: Option<&str>,
        files: &[(String, String)],
    ) -> Result<DocRequest> {
        self.check_may_answer(by, id)?;
        let request = self.doc_request(id)?;
        if !request.is_open() {
            return Err(Error::conflict(format!(
                "request {id} is already {}",
                request.outcome()
            )));
        }
        let named = request.files.iter().map(|f| &f.path);
        if !named.eq(files.iter().map(|f| &f.0)) {
            return Err(Error::invalid(format!(
                "an answer to request {id} covers each of its files"
            )));
        }
        let at = now();
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        tx.execute(
            "UPDATE approvals SET state = ?2, decided_by = ?3, decider_id = ?4, decided_at = ?5,
             used_at = ?6, note = ?7 WHERE id = ?1",
            params![
                id,
                if yes { "used" } else { "denied" },
                by.to_string(),
                by.person_id,
                at,
                yes.then_some(at),
                note.map(str::trim).filter(|n| !n.is_empty())
            ],
        )
        .map_err(sql)?;
        for (path, sha) in files {
            tx.execute(
                "UPDATE doc_request_files SET decided_sha = ?3 WHERE approval_id = ?1 AND path = ?2",
                params![id, path, sha],
            )
            .map_err(sql)?;
        }
        tx.commit().map_err(sql)?;
        let action = if yes { "approve" } else { "deny" };
        self.record(by, &format!("approval.{action}"), &request.target(), None)?;
        self.doc_request(id)
    }

    // The person takes their yes back.
    pub fn withdraw_doc_approval(
        &self,
        by: &Actor,
        id: i64,
        note: Option<&str>,
    ) -> Result<DocRequest> {
        self.check_may_answer(by, id)?;
        let request = self.doc_request(id)?;
        if request.state != ApprovalState::Used {
            return Err(Error::conflict(format!(
                "request {id} is {}, not approved",
                request.outcome()
            )));
        }
        self.conn
            .execute(
                "UPDATE approvals SET state = 'denied', decided_by = ?2, decider_id = ?3,
                 decided_at = ?4, note = ?5 WHERE id = ?1",
                params![
                    id,
                    by.to_string(),
                    by.person_id,
                    now(),
                    note.map(str::trim)
                        .filter(|n| !n.is_empty())
                        .unwrap_or("approval withdrawn")
                ],
            )
            .map_err(sql)?;
        self.record(by, "approval.withdraw", &request.target(), None)?;
        self.doc_request(id)
    }

    // Every question that is still open, of any doc.
    pub fn open_doc_requests(&self) -> Result<Vec<DocRequest>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT d.approval_id FROM doc_requests d JOIN approvals a ON a.id = d.approval_id
                 WHERE a.state = 'pending' ORDER BY d.approval_id",
            )
            .map_err(sql)?;
        let ids = stmt
            .query_map([], |row| row.get::<_, i64>(0))
            .map_err(sql)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sql)?;
        ids.into_iter().map(|id| self.doc_request(id)).collect()
    }

    // Whether this caller may take a question back that no longer applies:
    // any agent or person who writes in the project, as any session may ask
    // again, and for a doc in the user scope its person or their agents.
    pub fn check_may_take_back(&self, by: &Actor, id: i64) -> Result<DocRequest> {
        let request = self.doc_request(id)?;
        if request.user {
            if self.approval_person_id(id)? != by.person_id {
                return Err(Error::permission(format!(
                    "only {}, whose agent asked, or their agents take request {id} back",
                    request.person
                )));
            }
        } else {
            self.check_access(by, &request.project, Level::Write)?;
        }
        if !request.is_open() {
            return Err(Error::conflict(format!(
                "request {id} is already {}",
                request.outcome()
            )));
        }
        Ok(request)
    }

    pub fn take_back_doc_request(&self, by: &Actor, id: i64) -> Result<DocRequest> {
        let request = self.check_may_take_back(by, id)?;
        self.close_doc_request(by, &request, &format!("taken back by {by}"))?;
        self.doc_request(id)
    }

    // Ends an open question with no answer. The row is stored as denied, and
    // reads as expired: see `approval_row`.
    pub fn close_doc_request(&self, by: &Actor, request: &DocRequest, why: &str) -> Result<()> {
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        let closed = tx
            .execute(
                "UPDATE approvals SET state = 'denied' WHERE id = ?1 AND state = 'pending'",
                [request.id],
            )
            .map_err(sql)?;
        if closed == 0 {
            return Ok(());
        }
        tx.execute(
            "UPDATE doc_requests SET closed_why = ?2 WHERE approval_id = ?1",
            params![request.id, why],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)?;
        self.record(by, "approval.close", &request.target(), None)
    }
}

#[cfg(test)]
mod tests {
    use super::super::approvals::ApprovalFilter;
    use super::super::{NewApproval, NewSession};
    use super::*;

    fn person(db: &Db, name: &str) -> Actor {
        db.add_person(name).unwrap();
        db.authenticate(&db.add_person_token(name, "").unwrap())
            .unwrap()
            .unwrap()
    }

    fn agent(db: &Db, by: &Actor) -> Actor {
        let new = NewSession {
            agent: "claude".into(),
            machine: "dev".into(),
            ..Default::default()
        };
        let (_, token) = db.start_session(by, &new).unwrap();
        db.authenticate(&token).unwrap().unwrap()
    }

    fn of(doc: &str, label: &str, files: &[(&str, &str)]) -> NewDocRequest {
        NewDocRequest {
            doc: doc.into(),
            label: label.into(),
            files: files
                .iter()
                .map(|(p, s)| (p.to_string(), s.to_string()))
                .collect(),
            ..Default::default()
        }
    }

    fn seen(request: &DocRequest) -> Vec<(String, String)> {
        request
            .files
            .iter()
            .map(|f| (f.path.clone(), f.asked.clone()))
            .collect()
    }

    // The project `secret` is closed to everyone but Bo.
    fn setup() -> (Db, Actor, Actor, Actor) {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        let bo = person(&db, "Bo");
        db.grant("Bo", "secret", Level::Write).unwrap();
        let claude = agent(&db, &ana);
        (db, ana, bo, claude)
    }

    #[test]
    fn a_request_waits_for_a_person_past_the_session_that_asked() {
        let (db, ana, _, claude) = setup();
        let ask = of(
            "search",
            "storage decision",
            &[("index.md", "i1"), ("adr/001.md", "a1")],
        );
        assert!(
            db.ask_doc_request(&ana, Some("demo"), &ask).is_err(),
            "a person never asks"
        );
        let asked = db.ask_doc_request(&claude, Some("demo"), &ask).unwrap();
        assert_eq!(asked.question(), "Do you approve this storage decision?");
        assert_eq!(asked.page(), "/p/demo/docs/search");
        assert_eq!(
            asked.files.iter().map(|f| &f.path).collect::<Vec<_>>(),
            ["adr/001.md", "index.md"]
        );
        db.conn
            .execute("UPDATE sessions SET ended_at = 1", [])
            .unwrap();

        let open = db.approvals(None, ApprovalFilter::Open).unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].kind, ApprovalKind::Doc);
        assert_eq!(open[0].what(), "approve the storage decision of search");
        let reach = db.reach(&ana).unwrap();
        assert_eq!(db.approvals_to_decide(&ana, &reach).unwrap(), [asked.id]);
        assert!(db.lapsing_approvals(&reach).unwrap().is_empty());
    }

    #[test]
    fn asking_again_for_the_same_files_updates_the_open_question() {
        let (db, ana, _, claude) = setup();
        let plan = |sha| of("search", "plan", &[("index.md", sha)]);
        let first = db
            .ask_doc_request(&claude, Some("demo"), &plan("i1"))
            .unwrap();
        let other = agent(&db, &ana);
        let again = db
            .ask_doc_request(
                &other,
                Some("demo"),
                &of("search", "second plan", &[("index.md", "i2")]),
            )
            .unwrap();
        assert_eq!(again.id, first.id);
        assert_eq!(again.label, "second plan");
        assert_eq!(again.files[0].asked, "i2");
        assert_eq!(again.session, other.session_id().unwrap());
        for (project, doc, files) in [
            ("demo", "search", vec![("adr.md", "a1")]),
            ("demo", "search", vec![("adr.md", "a1"), ("index.md", "i2")]),
            ("demo", "other", vec![("index.md", "i1")]),
            ("alpha", "search", vec![("index.md", "i1")]),
        ] {
            let new = db
                .ask_doc_request(&claude, Some(project), &of(doc, "plan", &files))
                .unwrap();
            assert_ne!(new.id, first.id, "{project} {doc} {files:?}");
        }
        assert_eq!(db.doc_requests(Some("demo"), "search").unwrap().len(), 3);
        db.settle_doc_request(&ana, first.id, true, None, &seen(&again))
            .unwrap();
        let after = db
            .ask_doc_request(&claude, Some("demo"), &plan("i3"))
            .unwrap();
        assert_ne!(after.id, first.id, "an answered question stays answered");
    }

    #[test]
    fn only_a_person_who_writes_in_the_project_answers() {
        let (db, ana, bo, claude) = setup();
        let asked = db
            .ask_doc_request(
                &claude,
                Some("demo"),
                &of("search", "plan", &[("index.md", "i1")]),
            )
            .unwrap();
        db.grant("Ana", "demo", Level::Write).unwrap();
        db.grant("Bo", "demo", Level::Read).unwrap();
        for (who, by) in [("an agent", &claude), ("a reader", &bo)] {
            let refused = db
                .settle_doc_request(by, asked.id, true, None, &seen(&asked))
                .unwrap_err();
            assert_eq!(refused.kind(), crate::ErrorKind::Permission, "{who}");
            assert!(
                db.withdraw_doc_approval(by, asked.id, None).is_err(),
                "{who}"
            );
        }
        // The general way to answer shows no text, so it takes no doc.
        assert!(db.decide_approval(&ana, asked.id, true, None).is_err());
        assert!(db.decide_approval(&claude, asked.id, true, None).is_err());
        assert!(db.use_approval(&claude, asked.id).is_err());
        let general = NewApproval {
            kind: Some(ApprovalKind::Doc),
            subject: "plan of search".into(),
            ..Default::default()
        };
        assert!(db.ask_approval(&claude, "demo", &general).is_err());
        assert!(db.doc_request(asked.id).unwrap().is_open());

        let elsewhere = [("other.md".to_string(), "x".to_string())];
        assert!(
            db.settle_doc_request(&ana, asked.id, true, None, &elsewhere)
                .is_err(),
            "an answer covers the files that were asked about"
        );
        let yes = db
            .settle_doc_request(&ana, asked.id, true, Some(" go "), &seen(&asked))
            .unwrap();
        assert_eq!(yes.outcome(), "approved");
        assert_eq!(yes.note.as_deref(), Some("go"));
        assert_eq!(yes.files[0].decided.as_deref(), Some("i1"));
        assert!(
            db.settle_doc_request(&ana, asked.id, false, None, &seen(&asked))
                .is_err()
        );
        assert!(db.approvals(None, ApprovalFilter::Open).unwrap().is_empty());
        let back = db
            .withdraw_doc_approval(&ana, asked.id, Some("wait"))
            .unwrap();
        assert_eq!(back.outcome(), "sent back");
    }

    #[test]
    fn a_request_on_a_user_doc_is_for_its_person_alone() {
        let (db, ana, bo, claude) = setup();
        let ask = of("notes", "outline", &[("index.md", "i1")]);
        let asked = db.ask_doc_request(&claude, None, &ask).unwrap();
        assert_eq!(asked.page(), "/u/docs/notes");
        assert_eq!(asked.project, "", "the question is in no project");
        let question = db.approval(asked.id).unwrap();
        assert!(db.may_see_approval(&ana, &question));
        assert!(!db.may_see_approval(&bo, &question));
        assert!(db.may_decide_approval(&ana, &question));
        assert!(!db.may_decide_approval(&bo, &question));
        let own = db.approvals_to_decide(&ana, &db.reach(&ana).unwrap());
        assert_eq!(own.unwrap(), [asked.id]);
        let reach = db.reach(&bo).unwrap();
        assert!(db.approvals_to_decide(&bo, &reach).unwrap().is_empty());
        let theirs = agent(&db, &bo);
        let other = db.ask_doc_request(&theirs, None, &ask).unwrap();
        assert_ne!(other.id, asked.id, "each person answers their own agent");
        assert!(db.take_back_doc_request(&theirs, asked.id).is_err());
        assert_eq!(db.doc_requests(None, "notes").unwrap().len(), 2);
        assert!(db.doc_requests(Some("demo"), "notes").unwrap().is_empty());
    }

    #[test]
    fn a_question_is_taken_back_once_and_then_reads_as_closed() {
        let (db, ana, _, claude) = setup();
        let ask = of("search", "plan", &[("index.md", "i1")]);
        let asked = db.ask_doc_request(&claude, Some("demo"), &ask).unwrap();
        let other = agent(&db, &ana);
        let closed = db.take_back_doc_request(&other, asked.id).unwrap();
        assert_eq!(closed.outcome(), "closed");
        assert_eq!(
            closed.closed.as_deref(),
            Some("taken back by claude, started by Ana, on dev")
        );
        assert_eq!(closed.decided_by, None);
        assert!(db.take_back_doc_request(&claude, asked.id).is_err());
        assert!(
            db.settle_doc_request(&ana, asked.id, true, None, &seen(&asked))
                .is_err()
        );
        assert_ne!(
            db.ask_doc_request(&claude, Some("demo"), &ask).unwrap().id,
            asked.id
        );
    }

    #[test]
    fn a_request_checks_its_input() {
        let (db, _, _, claude) = setup();
        for (project, ask) in [
            ("demo", of("search", " ", &[("index.md", "i")])),
            ("demo", of("search", "two\nlines", &[("index.md", "i")])),
            ("demo", of("search", "plan", &[])),
            ("demo", of("../x", "plan", &[("index.md", "i")])),
            ("secret", of("search", "plan", &[("index.md", "i")])),
        ] {
            assert!(
                db.ask_doc_request(&claude, Some(project), &ask).is_err(),
                "{project} {ask:?}"
            );
        }
    }

    #[test]
    fn a_kind_from_a_later_ag_is_read_and_never_decided() {
        let (db, ana, _, claude) = setup();
        let asked = db
            .ask_approval(
                &claude,
                "demo",
                &NewApproval {
                    kind: Some(ApprovalKind::Merge),
                    subject: "git push".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let mut sent = serde_json::to_value(&asked).unwrap();
        sent["kind"] = "later".into();
        let read: super::super::Approval = serde_json::from_value(sent).unwrap();
        assert_eq!(read.kind, ApprovalKind::Other);
        assert!(!db.may_decide_approval(&ana, &read));
    }
}

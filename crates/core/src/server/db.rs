// The records of the ag server: people, their tokens, agent sessions and the
// log of every write. Documents, comments and memory stay as files in the
// store folders beside it; this file holds only who did what.

mod access;
mod admins;
mod allowed_globals;
mod approval_rules;
mod approvals;
mod devices;
mod doc_requests;
mod feedback;
mod hub_settings;
mod mail;
mod note_grants;
mod note_proposals;
mod notify;
mod place;
mod project_names;
mod runs;
mod secrets;
mod skill_syncs;
mod tag_proposals;
mod tags;
mod tasks;

pub use access::{Grant, Level, Reach};
pub use allowed_globals::{AllowChange, AllowList};
pub use approval_rules::ProjectRules;
pub use approvals::{
    APPROVED_TTL, Approval, ApprovalFilter, ApprovalKind, ApprovalState, DEFAULT_ASK_TTL,
    MAX_ASK_TTL, NEW_NOTE, NewApproval,
};
pub use devices::{Device, DeviceKind, DeviceSignature, NewDevice, RECOVERY, Recipients};
pub use doc_requests::{DocRequest, NewDocRequest, RequestFile};
pub use feedback::{
    Feedback, FeedbackFilter, FeedbackKind, FeedbackState, FeedbackVia, NewFeedback,
};
pub use hub_settings::{
    HUB_ENDPOINT, HUB_NAMESPACE, HUB_SECOND_COPY, HUB_TOKEN, HubChange, HubSettings,
};
pub use mail::{
    AgentName, Channel, ChannelKind, DEFAULT_HOPS, Envelope, InboxItem, LOG_LOAD_BUDGET, LogEntry,
    LogKind, LogState, MAIL_TAGS, MAX_HOPS, MAX_LOG_ACTIVE, MAX_LOG_ENTRY, MailFilter, Message,
    MessageKind, NewLogEntry, NewMessage, NewRoom, PURGE_AFTER, Receipt, Role, Room, RoomLog,
    RoomMember, RoomState, SUMMARIZE_AT, channel_label, check_mail_tag, check_room_name,
    entry_number as log_entry_number, log_envelope, number as mail_number,
    parse_entry_number as parse_log_entry_number, parse_number as parse_mail_number,
    question_state, reading_order as log_reading_order,
};
pub use note_proposals::{NoteProposal, NoteProposalState};
pub use notify::{MailNotify, Notice, NoticeCursor, Notices, NotifyChange, NotifyPrefs};
pub use place::Place;
pub use project_names::{MoveFailure, RENAME_KEY};
pub use runs::{
    BROWSER, Claimed, MAX_CHUNK, MAX_OUTPUT, MOST_RUNS, NewRun, NewRunner, Run, RunEnd, RunFilter,
    RunLog, RunState, RunWake, Runner, check_browser_endpoint,
};
pub use secrets::{
    ExpiryChange, GLOBAL, NewSecretVersion, Rotation, SecretKind, SecretRead, SecretScope,
    SecretVersion, SecretsOfEnv, encode as encode_ciphertext, in_use,
};
pub use skill_syncs::SkillSync;
pub use tag_proposals::{ProposalReason, Proposed, TagDecided, TagDecision, TagProposal};
pub use tags::{Tag, TagState, Tagged};
pub use tasks::{Task, TaskFilter, TaskState, TaskStep};

use super::actor::{self, Actor, AgentSeat};
use super::token::{self, Kind};
use crate::{Error, Result};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use std::collections::BTreeSet;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub const FILE: &str = "server.sqlite";
pub(super) const VERSION: i64 = 23;

// The longest an agent session token lives, and the default.
pub const MAX_AGENT_TTL: i64 = 7 * 24 * 60 * 60;
pub const DEFAULT_AGENT_TTL: i64 = 24 * 60 * 60;
// How long a browser stays signed in.
pub const WEB_TTL: i64 = 30 * 24 * 60 * 60;

const SCHEMA: &str = "
CREATE TABLE people (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE COLLATE NOCASE,
    created_at INTEGER NOT NULL,
    removed_at INTEGER
);
CREATE TABLE sessions (
    id TEXT PRIMARY KEY,
    person_id INTEGER NOT NULL REFERENCES people(id),
    agent TEXT NOT NULL,
    machine TEXT NOT NULL,
    harness_session TEXT,
    project TEXT,
    started_at INTEGER NOT NULL,
    last_seen_at INTEGER NOT NULL,
    ended_at INTEGER
);
CREATE TABLE tokens (
    id INTEGER PRIMARY KEY,
    hash BLOB NOT NULL UNIQUE,
    person_id INTEGER NOT NULL REFERENCES people(id),
    session_id TEXT REFERENCES sessions(id),
    label TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    expires_at INTEGER,
    revoked_at INTEGER
);
CREATE TABLE events (
    id INTEGER PRIMARY KEY,
    at INTEGER NOT NULL,
    person_id INTEGER NOT NULL REFERENCES people(id),
    session_id TEXT REFERENCES sessions(id),
    actor TEXT NOT NULL,
    action TEXT NOT NULL,
    target TEXT NOT NULL,
    commit_id TEXT
);
CREATE INDEX sessions_person ON sessions(person_id);
CREATE INDEX events_at ON events(at);
";

// Version 2: who may read or write a project. A project with no row here is
// open to every person of the server.
const ACCESS: &str = "
CREATE TABLE access (
    project TEXT NOT NULL,
    person_id INTEGER NOT NULL REFERENCES people(id),
    level TEXT NOT NULL CHECK (level IN ('read', 'write')),
    granted_at INTEGER NOT NULL,
    PRIMARY KEY (project, person_id)
);
";

// Version 3: where each agent session works, as its hooks report it: the
// worktree, its branch and the commit it is on.
const PLACE: &str = "
ALTER TABLE sessions ADD COLUMN worktree TEXT;
ALTER TABLE sessions ADD COLUMN branch TEXT;
ALTER TABLE sessions ADD COLUMN head TEXT;
ALTER TABLE sessions ADD COLUMN placed_at INTEGER;
";

// Version 4: the tasks of each project, and the steps each one took.
const TASKS: &str = "
CREATE TABLE tasks (
    id INTEGER PRIMARY KEY,
    project TEXT NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL DEFAULT '',
    state TEXT NOT NULL CHECK (state IN ('open', 'claimed', 'done')),
    created_by TEXT NOT NULL,
    creator_id INTEGER NOT NULL REFERENCES people(id),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    holder TEXT,
    holder_person_id INTEGER REFERENCES people(id),
    holder_session TEXT REFERENCES sessions(id),
    claimed_at INTEGER,
    for_person_id INTEGER REFERENCES people(id),
    note TEXT,
    done_at INTEGER
);
CREATE TABLE task_steps (
    id INTEGER PRIMARY KEY,
    task_id INTEGER NOT NULL REFERENCES tasks(id),
    at INTEGER NOT NULL,
    actor TEXT NOT NULL,
    action TEXT NOT NULL,
    note TEXT
);
CREATE INDEX tasks_project ON tasks(project, state);
CREATE INDEX task_steps_task ON task_steps(task_id);
";

// Version 5: runners on people's machines, the runs they do with their
// output, and the server's settings, such as the shared browser pool.
const RUNS: &str = "
CREATE TABLE runners (
    id INTEGER PRIMARY KEY,
    person_id INTEGER NOT NULL REFERENCES people(id),
    name TEXT NOT NULL,
    harnesses TEXT NOT NULL DEFAULT '',
    projects TEXT NOT NULL DEFAULT '',
    slots INTEGER NOT NULL DEFAULT 1,
    started_at INTEGER NOT NULL,
    last_seen_at INTEGER NOT NULL,
    UNIQUE (person_id, name)
);
CREATE TABLE runs (
    id INTEGER PRIMARY KEY,
    project TEXT NOT NULL,
    person_id INTEGER NOT NULL REFERENCES people(id),
    asked_by TEXT NOT NULL,
    harness TEXT NOT NULL,
    prompt TEXT NOT NULL,
    task_id INTEGER REFERENCES tasks(id),
    machine TEXT,
    runner_id INTEGER REFERENCES runners(id),
    session_id TEXT REFERENCES sessions(id),
    branch TEXT,
    worktree TEXT,
    state TEXT NOT NULL CHECK (state IN ('queued', 'running', 'done', 'failed', 'stopped')),
    exit_code INTEGER,
    note TEXT,
    created_at INTEGER NOT NULL,
    started_at INTEGER,
    ended_at INTEGER,
    stop_requested_at INTEGER,
    output BLOB NOT NULL DEFAULT x'',
    output_total INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE INDEX runs_state ON runs(state, person_id);
";

// Version 6: an agent session asks a person for a yes before a risky step,
// a merge into a protected branch, or the use of guarded secrets.
const APPROVALS: &str = "
CREATE TABLE approvals (
    id INTEGER PRIMARY KEY,
    project TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('secret', 'merge', 'step')),
    subject TEXT NOT NULL,
    details TEXT NOT NULL DEFAULT '',
    person_id INTEGER NOT NULL REFERENCES people(id),
    session_id TEXT NOT NULL REFERENCES sessions(id),
    asked_by TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('pending', 'approved', 'denied', 'used')),
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    decided_by TEXT,
    decider_id INTEGER REFERENCES people(id),
    decided_at INTEGER,
    note TEXT,
    used_at INTEGER
);
CREATE INDEX approvals_state ON approvals(state, project);
CREATE INDEX approvals_session ON approvals(session_id, kind);
";

// A change to a global skill or the global rules that an agent asks for
// waits for a person's yes too. SQLite cannot widen a CHECK, so the table is
// made again with its rows. And the skills each machine last fetched, so
// the hub knows who runs which version.
const SKILLS: &str = "
CREATE TABLE approvals_next (
    id INTEGER PRIMARY KEY,
    project TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('secret', 'merge', 'step', 'skill')),
    subject TEXT NOT NULL,
    details TEXT NOT NULL DEFAULT '',
    person_id INTEGER NOT NULL REFERENCES people(id),
    session_id TEXT NOT NULL REFERENCES sessions(id),
    asked_by TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('pending', 'approved', 'denied', 'used')),
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    decided_by TEXT,
    decider_id INTEGER REFERENCES people(id),
    decided_at INTEGER,
    note TEXT,
    used_at INTEGER
);
INSERT INTO approvals_next SELECT * FROM approvals;
DROP TABLE approvals;
ALTER TABLE approvals_next RENAME TO approvals;
CREATE INDEX approvals_state ON approvals(state, project);
CREATE INDEX approvals_session ON approvals(session_id, kind);
CREATE TABLE skill_syncs (
    person_id INTEGER NOT NULL REFERENCES people(id),
    machine TEXT NOT NULL,
    scope TEXT NOT NULL,
    skill TEXT NOT NULL,
    revision TEXT NOT NULL,
    synced_at INTEGER NOT NULL,
    PRIMARY KEY (person_id, machine, scope, skill)
);
";

// Version 8: the mailroom. Rooms of a project hold channels and direct
// threads; people and named agents are their members; every message is a
// row, and each member it reaches has a receipt that says when it was
// delivered and read. A member is a person's name or an agent's `@name`.
const MAIL: &str = "
CREATE TABLE rooms (
    id INTEGER PRIMARY KEY,
    project TEXT NOT NULL,
    name TEXT NOT NULL,
    purpose TEXT NOT NULL DEFAULT '',
    state TEXT NOT NULL CHECK (state IN ('open', 'closing', 'archived', 'deleted')),
    created_by TEXT NOT NULL,
    creator_id INTEGER NOT NULL REFERENCES people(id),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    closing_at INTEGER,
    archived_at INTEGER,
    deleted_at INTEGER,
    deleted_by TEXT,
    state_before_delete TEXT
);
CREATE UNIQUE INDEX rooms_name ON rooms(project, name) WHERE state != 'deleted';
CREATE TABLE room_members (
    room_id INTEGER NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
    member TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('lead', 'member')),
    added_by TEXT NOT NULL,
    added_at INTEGER NOT NULL,
    PRIMARY KEY (room_id, member)
);
CREATE TABLE agent_names (
    project TEXT NOT NULL,
    name TEXT NOT NULL,
    person_id INTEGER NOT NULL REFERENCES people(id),
    session_id TEXT REFERENCES sessions(id),
    wake TEXT NOT NULL DEFAULT 'pull',
    may_open_rooms INTEGER NOT NULL DEFAULT 0,
    state TEXT,
    state_note TEXT,
    state_at INTEGER,
    created_at INTEGER NOT NULL,
    bound_at INTEGER NOT NULL,
    PRIMARY KEY (project, name)
);
CREATE INDEX agent_names_session ON agent_names(session_id);
CREATE TABLE channels (
    id INTEGER PRIMARY KEY,
    room_id INTEGER NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('channel', 'direct')),
    topic TEXT NOT NULL DEFAULT '',
    people_only INTEGER NOT NULL DEFAULT 0,
    created_by TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    UNIQUE (room_id, name)
);
CREATE TABLE channel_members (
    channel_id INTEGER NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    member TEXT NOT NULL,
    listen INTEGER NOT NULL DEFAULT 1,
    joined_at INTEGER NOT NULL,
    PRIMARY KEY (channel_id, member)
);
CREATE TABLE messages (
    id INTEGER PRIMARY KEY,
    room_id INTEGER NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
    channel_id INTEGER NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    reply_to INTEGER REFERENCES messages(id) ON DELETE SET NULL,
    author TEXT NOT NULL,
    author_kind TEXT NOT NULL CHECK (author_kind IN ('person', 'agent', 'system')),
    person_id INTEGER REFERENCES people(id),
    session_id TEXT REFERENCES sessions(id),
    actor TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('note', 'task', 'system')),
    to_names TEXT NOT NULL DEFAULT '',
    cites TEXT NOT NULL DEFAULT '',
    task_id INTEGER REFERENCES tasks(id),
    body TEXT NOT NULL,
    hops INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);
CREATE INDEX messages_channel ON messages(channel_id, id);
CREATE INDEX messages_session ON messages(session_id, created_at);
CREATE TABLE receipts (
    message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    member TEXT NOT NULL,
    project TEXT NOT NULL,
    addressed INTEGER NOT NULL DEFAULT 0,
    delivered_at INTEGER,
    via TEXT,
    read_at INTEGER,
    PRIMARY KEY (message_id, member)
);
CREATE INDEX receipts_member ON receipts(project, member, read_at);
";

// Version 9: mail wakes an agent that cannot hear it. A runner resumes a
// closed session, or types a nudge into a live Rex pane. An agent name
// keeps the folder its session works in and its Rex block; a wake run
// says whom it wakes, for which message, and how.
const WAKE: &str = "
ALTER TABLE agent_names ADD COLUMN folder TEXT;
ALTER TABLE agent_names ADD COLUMN rex_block TEXT;
ALTER TABLE runs ADD COLUMN wake TEXT CHECK (wake IN ('resume', 'nudge'));
ALTER TABLE runs ADD COLUMN wake_agent TEXT;
ALTER TABLE runs ADD COLUMN wake_mail INTEGER;
ALTER TABLE runs ADD COLUMN resume TEXT;
ALTER TABLE runs ADD COLUMN folder TEXT;
ALTER TABLE runs ADD COLUMN rex_block TEXT;
CREATE INDEX runs_wake ON runs(project, wake_agent, state);
";

// Version 10: a room may set how many agent replies in a row it takes
// before a person has to step in. Empty means the default.
const HOPS: &str = "
ALTER TABLE rooms ADD COLUMN max_hops INTEGER;
";

// Version 11: an agent name can be taken for one room alone, so two crews
// of a project each have their own @codex. Room 0 is the name for the whole
// project, as every name was before. A wake run says which of the names it
// woke, by the room the name was taken for.
const ROOM_NAMES: &str = "
CREATE TABLE agent_names_next (
    project TEXT NOT NULL,
    room_id INTEGER NOT NULL DEFAULT 0,
    name TEXT NOT NULL,
    person_id INTEGER NOT NULL REFERENCES people(id),
    session_id TEXT REFERENCES sessions(id),
    wake TEXT NOT NULL DEFAULT 'pull',
    may_open_rooms INTEGER NOT NULL DEFAULT 0,
    state TEXT,
    state_note TEXT,
    state_at INTEGER,
    created_at INTEGER NOT NULL,
    bound_at INTEGER NOT NULL,
    folder TEXT,
    rex_block TEXT,
    PRIMARY KEY (project, room_id, name)
);
INSERT INTO agent_names_next (project, room_id, name, person_id, session_id, wake,
    may_open_rooms, state, state_note, state_at, created_at, bound_at, folder, rex_block)
    SELECT project, 0, name, person_id, session_id, wake, may_open_rooms, state, state_note,
    state_at, created_at, bound_at, folder, rex_block FROM agent_names;
DROP TABLE agent_names;
ALTER TABLE agent_names_next RENAME TO agent_names;
CREATE INDEX agent_names_session ON agent_names(session_id);
CREATE INDEX agent_names_name ON agent_names(project, name);
ALTER TABLE runs ADD COLUMN wake_room INTEGER NOT NULL DEFAULT 0;
";

// Version 12: the vault lives on the server as ciphertext. A device is a
// machine's public keys, signed by the machine itself; another device may
// sign it too, and a client trusts a device only through such signatures,
// never on the server's word. Each version of a secret is ciphertext signed
// by the device that wrote it, in a scope: a project (p/<project>) or a
// person's own secrets (u/<person>). Every read of ciphertext is logged.
const VAULT: &str = "
CREATE TABLE devices (
    id INTEGER PRIMARY KEY,
    person_id INTEGER NOT NULL REFERENCES people(id),
    name TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('device', 'recovery')),
    recipient TEXT NOT NULL,
    signer TEXT NOT NULL,
    signature TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    revoked_at INTEGER
);
CREATE UNIQUE INDEX devices_live ON devices(person_id, name) WHERE revoked_at IS NULL;
CREATE TABLE device_signatures (
    device_id INTEGER NOT NULL REFERENCES devices(id),
    by_device INTEGER NOT NULL REFERENCES devices(id),
    signature TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (device_id, by_device)
);
CREATE TABLE secret_scopes (
    scope TEXT PRIMARY KEY,
    revision INTEGER NOT NULL
);
CREATE TABLE secret_versions (
    id INTEGER PRIMARY KEY,
    scope TEXT NOT NULL,
    env TEXT NOT NULL,
    name TEXT NOT NULL,
    version TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('value', 'file', 'deleted', 'pin')),
    target TEXT,
    ciphertext BLOB,
    signature TEXT NOT NULL,
    device_id INTEGER NOT NULL REFERENCES devices(id),
    person_id INTEGER NOT NULL REFERENCES people(id),
    session_id TEXT,
    sealed_to TEXT NOT NULL DEFAULT '',
    revision INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    UNIQUE (scope, env, name, version)
);
CREATE INDEX secret_versions_env ON secret_versions(scope, env, name);
CREATE TABLE secret_reads (
    id INTEGER PRIMARY KEY,
    at INTEGER NOT NULL,
    person_id INTEGER NOT NULL REFERENCES people(id),
    session_id TEXT,
    actor TEXT NOT NULL,
    machine TEXT NOT NULL,
    scope TEXT NOT NULL,
    env TEXT NOT NULL,
    names TEXT NOT NULL,
    approval_id INTEGER
);
CREATE INDEX secret_reads_scope ON secret_reads(scope, at);
";

// Version 13: feedback on ag itself, from the agents and people who use it:
// what is wrong or missing, who hit it where, and what came of it.
const FEEDBACK: &str = "
CREATE TABLE feedback (
    id INTEGER PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('bug', 'missing', 'docs', 'other')),
    title TEXT NOT NULL,
    body TEXT NOT NULL DEFAULT '',
    about TEXT NOT NULL DEFAULT '',
    project TEXT,
    person_id INTEGER NOT NULL REFERENCES people(id),
    session_id TEXT REFERENCES sessions(id),
    sent_by TEXT NOT NULL,
    agent TEXT,
    machine TEXT,
    version TEXT NOT NULL DEFAULT '',
    via TEXT NOT NULL CHECK (via IN ('cli', 'mcp', 'api')),
    state TEXT NOT NULL CHECK (state IN ('open', 'handled', 'dismissed')),
    count INTEGER NOT NULL DEFAULT 1,
    created_at INTEGER NOT NULL,
    last_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    handled_by TEXT,
    handled_at INTEGER,
    note TEXT
);
CREATE INDEX feedback_state ON feedback(state, last_at);
";

// Version 14: when a secret's value stops working, as seconds since 1970
// in UTC. Plain text next to the ciphertext, so lists show it unopened.
const EXPIRY: &str = "
ALTER TABLE secret_versions ADD COLUMN expires_at INTEGER;
";

// Version 15: an agent that may not open rooms asks its person for a yes to
// open one, in the approvals queue. SQLite cannot widen a CHECK, so the
// table is made again with its rows.
const ROOM_APPROVALS: &str = "
CREATE TABLE approvals_next (
    id INTEGER PRIMARY KEY,
    project TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('secret', 'merge', 'step', 'skill', 'room')),
    subject TEXT NOT NULL,
    details TEXT NOT NULL DEFAULT '',
    person_id INTEGER NOT NULL REFERENCES people(id),
    session_id TEXT NOT NULL REFERENCES sessions(id),
    asked_by TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('pending', 'approved', 'denied', 'used')),
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    decided_by TEXT,
    decider_id INTEGER REFERENCES people(id),
    decided_at INTEGER,
    note TEXT,
    used_at INTEGER
);
INSERT INTO approvals_next SELECT * FROM approvals;
DROP TABLE approvals;
ALTER TABLE approvals_next RENAME TO approvals;
CREATE INDEX approvals_state ON approvals(state, project);
CREATE INDEX approvals_session ON approvals(session_id, kind);
";

// Version 16: every mail has a number, #412, that names it on the whole
// server and is never given to another mail, even after a deleted room's
// messages are purged. A message counts the questions it asks, and a
// receipt says when its member answered them and with which reply. The
// counts and answers of mail written before this step are filled in once,
// from the bodies, by `Db::fill_questions`.
const MAIL_NUMBERS: &str = "
ALTER TABLE messages ADD COLUMN questions INTEGER NOT NULL DEFAULT -1;
ALTER TABLE receipts ADD COLUMN answered_at INTEGER;
ALTER TABLE receipts ADD COLUMN answer_id INTEGER;
CREATE TABLE mail_numbers (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    last INTEGER NOT NULL
);
INSERT INTO mail_numbers (id, last) SELECT 1, COALESCE(MAX(id), 0) FROM messages;
";

// Version 17: each room keeps a captain's log, typed entries that its lead
// writes and people correct. An entry's text never changes: closing,
// superseding, striking, pinning and confirming change only the state
// columns, and the events say who did each. The log goes with its room.
const ROOM_LOG: &str = "
CREATE TABLE room_log (
    id INTEGER PRIMARY KEY,
    room_id INTEGER NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('decision', 'rule', 'open', 'summary', 'handover')),
    text TEXT NOT NULL,
    author TEXT NOT NULL,
    author_kind TEXT NOT NULL CHECK (author_kind IN ('person', 'agent', 'system')),
    person_id INTEGER REFERENCES people(id),
    session_id TEXT REFERENCES sessions(id),
    cites TEXT NOT NULL DEFAULT '',
    supersedes TEXT NOT NULL DEFAULT '',
    superseded_by INTEGER,
    state TEXT NOT NULL CHECK (state IN ('active', 'closed', 'superseded', 'struck')),
    pinned INTEGER NOT NULL DEFAULT 0,
    confirmed_by TEXT,
    confirmed_at INTEGER,
    state_by TEXT,
    state_note TEXT,
    state_at INTEGER,
    created_at INTEGER NOT NULL
);
CREATE INDEX room_log_room ON room_log(room_id, state, id);
";

// Version 18: tags. A tag is a global name such as #macos, with a one-line
// description; an alias points another name at it. Tasks, and later sheets
// and pages, carry tags in `item_tags`; a doc carries them in its own
// frontmatter. An agent proposes a new tag as an approval of kind `tag`,
// and every session that proposed or joined it is kept with its reason.
// The approvals table is made again to widen its kinds, also by `note`,
// so the next kind needs no rebuild.
const TAGS: &str = "
CREATE TABLE tags (
    name TEXT PRIMARY KEY,
    description TEXT NOT NULL DEFAULT '',
    state TEXT NOT NULL CHECK (state IN ('approved', 'pending', 'retired')),
    created_by TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE tag_aliases (
    alias TEXT PRIMARY KEY,
    tag TEXT NOT NULL REFERENCES tags(name) ON DELETE CASCADE,
    created_by TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX tag_aliases_tag ON tag_aliases(tag);
CREATE TABLE item_tags (
    kind TEXT NOT NULL CHECK (kind IN ('task', 'sheet', 'page')),
    project TEXT NOT NULL,
    item TEXT NOT NULL,
    tag TEXT NOT NULL REFERENCES tags(name) ON DELETE CASCADE,
    position INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (kind, project, item, tag)
);
CREATE INDEX item_tags_tag ON item_tags(tag);
CREATE TABLE tag_proposals (
    id INTEGER PRIMARY KEY,
    tag TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('pending', 'approved', 'declined')),
    created_at INTEGER NOT NULL,
    decided_by TEXT,
    decided_at INTEGER,
    outcome TEXT
);
CREATE UNIQUE INDEX tag_proposals_open ON tag_proposals(tag) WHERE state = 'pending';
CREATE TABLE tag_proposal_sessions (
    proposal_id INTEGER NOT NULL REFERENCES tag_proposals(id) ON DELETE CASCADE,
    session_id TEXT NOT NULL REFERENCES sessions(id),
    person_id INTEGER NOT NULL REFERENCES people(id),
    approval_id INTEGER,
    reason TEXT NOT NULL,
    joined_at INTEGER NOT NULL,
    PRIMARY KEY (proposal_id, session_id)
);
CREATE TABLE approvals_next (
    id INTEGER PRIMARY KEY,
    project TEXT NOT NULL,
    kind TEXT NOT NULL
        CHECK (kind IN ('secret', 'merge', 'step', 'skill', 'room', 'tag', 'note')),
    subject TEXT NOT NULL,
    details TEXT NOT NULL DEFAULT '',
    person_id INTEGER NOT NULL REFERENCES people(id),
    session_id TEXT NOT NULL REFERENCES sessions(id),
    asked_by TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('pending', 'approved', 'denied', 'used')),
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    decided_by TEXT,
    decider_id INTEGER REFERENCES people(id),
    decided_at INTEGER,
    note TEXT,
    used_at INTEGER
);
INSERT INTO approvals_next SELECT * FROM approvals;
DROP TABLE approvals;
ALTER TABLE approvals_next RENAME TO approvals;
CREATE INDEX approvals_state ON approvals(state, project);
CREATE INDEX approvals_session ON approvals(session_id, kind);
";

// Version 19: which agent session may read which of its person's notes.
// Referencing a note as [[name]] in a prompt grants that session the note
// until the session ends; nothing else does.
const NOTE_GRANTS: &str = "
CREATE TABLE note_grants (
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    person_id INTEGER NOT NULL REFERENCES people(id),
    name TEXT NOT NULL,
    granted_at INTEGER NOT NULL,
    PRIMARY KEY (session_id, name)
);
CREATE INDEX note_grants_person ON note_grants(person_id, name);
";

// Version 20: an agent's proposed text for one of its person's notes, or a
// new note, which waits as a `note` approval until the person accepts or
// declines it. `base` is the revision the agent read, none for a new note;
// `revision` is the one the server wrote when the person accepted it.
const NOTE_PROPOSALS: &str = "
CREATE TABLE note_proposals (
    id INTEGER PRIMARY KEY,
    person_id INTEGER NOT NULL REFERENCES people(id),
    name TEXT NOT NULL,
    base TEXT,
    text TEXT NOT NULL,
    reason TEXT NOT NULL,
    session_id TEXT NOT NULL REFERENCES sessions(id),
    approval_id INTEGER NOT NULL REFERENCES approvals(id),
    state TEXT NOT NULL CHECK (state IN ('pending', 'accepted', 'declined')),
    created_at INTEGER NOT NULL,
    decided_at INTEGER,
    edited INTEGER NOT NULL DEFAULT 0,
    revision TEXT
);
CREATE INDEX note_proposals_person ON note_proposals(person_id, state);
CREATE UNIQUE INDEX note_proposals_approval ON note_proposals(approval_id);
";

// Version 21: the notes a person's message referenced as [[name]], copied
// when it was sent, so its readers get that copy at that revision and never
// the person's notes. An agent's message keeps none.
const MESSAGE_NOTES: &str = "
CREATE TABLE message_notes (
    message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    name TEXT NOT NULL,
    referenced TEXT NOT NULL,
    revision TEXT NOT NULL,
    owner TEXT NOT NULL,
    title TEXT NOT NULL,
    source TEXT NOT NULL,
    source_author TEXT NOT NULL,
    body TEXT NOT NULL,
    PRIMARY KEY (message_id, position)
);
";

// Version 22: what a session's hooks last said it does, also when it holds
// no mail name.
const SESSION_STATE: &str = "
ALTER TABLE sessions ADD COLUMN state TEXT;
ALTER TABLE sessions ADD COLUMN state_note TEXT;
ALTER TABLE sessions ADD COLUMN state_at INTEGER;
ALTER TABLE sessions ADD COLUMN state_order INTEGER;
";

// Version 23: a question about files of a doc, which waits as a `doc` approval
// until a person decides it. `asked_sha` is a file's hash when the agent
// asked, `decided_sha` the one the person answered for. The approvals table is
// built again to hold the new kind.
const DOC_REQUESTS: &str = "
CREATE TABLE approvals_next (
    id INTEGER PRIMARY KEY,
    project TEXT NOT NULL,
    kind TEXT NOT NULL
        CHECK (kind IN ('secret', 'merge', 'step', 'skill', 'room', 'tag', 'note', 'doc')),
    subject TEXT NOT NULL,
    details TEXT NOT NULL DEFAULT '',
    person_id INTEGER NOT NULL REFERENCES people(id),
    session_id TEXT NOT NULL REFERENCES sessions(id),
    asked_by TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('pending', 'approved', 'denied', 'used')),
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    decided_by TEXT,
    decider_id INTEGER REFERENCES people(id),
    decided_at INTEGER,
    note TEXT,
    used_at INTEGER
);
INSERT INTO approvals_next SELECT * FROM approvals;
DROP TABLE approvals;
ALTER TABLE approvals_next RENAME TO approvals;
CREATE INDEX approvals_state ON approvals(state, project);
CREATE INDEX approvals_session ON approvals(session_id, kind);
CREATE TABLE doc_requests (
    approval_id INTEGER PRIMARY KEY REFERENCES approvals(id),
    scope TEXT NOT NULL CHECK (scope IN ('project', 'user')),
    doc TEXT NOT NULL,
    label TEXT NOT NULL,
    closed_why TEXT
);
CREATE INDEX doc_requests_doc ON doc_requests(doc, scope);
CREATE TABLE doc_request_files (
    approval_id INTEGER NOT NULL REFERENCES doc_requests(approval_id),
    path TEXT NOT NULL,
    asked_sha TEXT NOT NULL,
    decided_sha TEXT,
    PRIMARY KEY (approval_id, path)
);
";

// The versions whose step drops a table that another one refers to. SQLite
// refuses that while it enforces foreign keys, and it cannot stop enforcing
// them inside a transaction.
const REBUILDS: [i64; 1] = [23];

// Each step takes the database from the version before it to its own.
const STEPS: [&str; 23] = [
    SCHEMA,
    ACCESS,
    PLACE,
    TASKS,
    RUNS,
    APPROVALS,
    SKILLS,
    MAIL,
    WAKE,
    HOPS,
    ROOM_NAMES,
    VAULT,
    FEEDBACK,
    EXPIRY,
    ROOM_APPROVALS,
    MAIL_NUMBERS,
    ROOM_LOG,
    TAGS,
    NOTE_GRANTS,
    NOTE_PROPOSALS,
    MESSAGE_NOTES,
    SESSION_STATE,
    DOC_REQUESTS,
];

pub struct Db {
    conn: Connection,
    // The writes that change nothing a page has to fetch again.
    unseen: std::cell::Cell<u64>,
}

impl Db {
    /// Moves whenever anything writes to the database, through this
    /// connection or another one: a console's live stream looks again only
    /// when it moves. That a runner was seen again does not move it.
    pub fn generation(&self) -> Result<(u64, i64)> {
        let version: i64 = self
            .conn
            .query_row("PRAGMA data_version", [], |row| row.get(0))
            .map_err(sql)?;
        Ok((self.conn.total_changes() - self.unseen.get(), version))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub id: i64,
    pub name: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenInfo {
    pub id: i64,
    pub person: String,
    pub label: String,
    pub session: Option<String>,
    pub created_at: i64,
    pub expires_at: Option<i64>,
    pub revoked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub id: String,
    pub person: String,
    pub agent: String,
    pub machine: String,
    pub harness_session: Option<String>,
    pub project: Option<String>,
    pub started_at: i64,
    pub last_seen_at: i64,
    pub ended_at: Option<i64>,
    // Where the session works, once its hooks have said.
    pub worktree: Option<String>,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub placed_at: Option<i64>,
    // What its hooks last said it does, why, and when, once they have.
    pub state: Option<String>,
    pub state_note: Option<String>,
    pub state_at: Option<i64>,
}

// What an agent's hook tells the server when its session starts.
#[derive(Debug, Clone, Default)]
pub struct NewSession {
    pub agent: String,
    pub machine: String,
    pub harness_session: Option<String>,
    pub project: Option<String>,
    pub ttl: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub id: i64,
    pub at: i64,
    pub actor: String,
    pub action: String,
    pub target: String,
    pub commit_id: Option<String>,
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn sql(e: rusqlite::Error) -> Error {
    Error::new(format!("server database: {e}"))
}

fn version_of(conn: &Connection) -> Result<i64> {
    conn.pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(sql)
}

// The words of a search, at most eight, each as a LIKE pattern that finds
// it anywhere, with `\` escaping LIKE's own % and _.
fn like_words(text: &str) -> Vec<String> {
    text.split_whitespace()
        .take(8)
        .map(|word| {
            let mut pattern = String::from("%");
            for c in word.chars() {
                if matches!(c, '%' | '_' | '\\') {
                    pattern.push('\\');
                }
                pattern.push(c);
            }
            pattern.push('%');
            pattern
        })
        .collect()
}

// A condition that needs every word in one of `columns`, with the words
// as the parameters ?1, ?2 and on.
fn like_clause(words: usize, columns: &[&str]) -> String {
    (1..=words)
        .map(|n| {
            let any: Vec<String> = columns
                .iter()
                .map(|c| format!("{c} LIKE ?{n} ESCAPE '\\'"))
                .collect();
            format!("({})", any.join(" OR "))
        })
        .collect::<Vec<_>>()
        .join(" AND ")
}

// An empty database as ag made it at `version`.
pub(super) fn fresh(version: i64) -> Result<Connection> {
    let conn = Connection::open_in_memory().map_err(sql)?;
    for (step, _) in STEPS.iter().zip(0..version) {
        conn.execute_batch(step).map_err(sql)?;
    }
    Ok(conn)
}

// Each column of each table, as the table's name and its own.
pub(super) fn columns(conn: &Connection) -> Result<BTreeSet<(String, String)>> {
    conn.prepare(
        "SELECT t.name, c.name FROM sqlite_master t, pragma_table_info(t.name) c
         WHERE t.type = 'table'",
    )
    .and_then(|mut s| s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
    .map_err(sql)
}

impl Db {
    pub fn open(path: &Path) -> Result<Db> {
        let conn = Connection::open(path).map_err(sql)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(sql)?;
        // The number of the version does not say it alone, since another ag
        // may have given that number to another step.
        if super::history::is_marked(&conn)? {
            return Err(Error::new(
                "the server database holds the history, and this ag still writes it to git: update ag",
            ));
        }
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(sql)?;
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(sql)?;
        let db = Db {
            conn,
            unseen: Default::default(),
        };
        db.migrate()?;
        restrict(path);
        Ok(db)
    }

    #[cfg(test)]
    pub(crate) fn in_memory() -> Db {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        let db = Db {
            conn,
            unseen: Default::default(),
        };
        db.migrate().unwrap();
        db
    }

    fn migrate(&self) -> Result<()> {
        let version = version_of(&self.conn)?;
        if version > VERSION {
            return Err(Error::new(format!(
                "the server database is at version {version}, newer than this ag knows ({VERSION}): update ag"
            )));
        }
        for (step, at) in STEPS.iter().zip(1..).skip(version.max(0) as usize) {
            if REBUILDS.contains(&at) {
                self.enforce_foreign_keys(false)?;
                let moved = self.take_step(step, at);
                self.enforce_foreign_keys(true)?;
                moved?;
            } else {
                self.take_step(step, at)?;
            }
        }
        self.fill_questions()
    }

    fn enforce_foreign_keys(&self, on: bool) -> Result<()> {
        self.conn
            .pragma_update(None, "foreign_keys", on)
            .map_err(sql)
    }

    // Another process can open the same database meanwhile, so the version is
    // read again under the write lock, and a step it took is not taken twice.
    fn take_step(&self, step: &str, at: i64) -> Result<()> {
        let tx =
            Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate).map_err(sql)?;
        if version_of(&tx)? >= at {
            return Ok(());
        }
        tx.execute_batch(step).map_err(sql)?;
        if REBUILDS.contains(&at) {
            let broken = tx
                .query_row("PRAGMA foreign_key_check", [], |row| {
                    row.get::<_, String>(0)
                })
                .optional()
                .map_err(sql)?;
            if let Some(table) = broken {
                return Err(Error::new(format!(
                    "the server database did not move to version {at}: a row of {table} refers to one that is not there"
                )));
            }
        }
        tx.pragma_update(None, "user_version", at).map_err(sql)?;
        tx.commit().map_err(sql)
    }

    pub fn add_person(&self, name: &str) -> Result<Person> {
        actor::check_person_name(name)?;
        let at = now();
        let existing: Option<(i64, Option<i64>)> = self
            .conn
            .query_row(
                "SELECT id, removed_at FROM people WHERE name = ?1",
                [name],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(sql)?;
        match existing {
            Some((_, None)) => Err(Error::conflict(format!("{name} is already a person here"))),
            Some((id, Some(_))) => {
                self.conn
                    .execute(
                        "UPDATE people SET removed_at = NULL, name = ?2 WHERE id = ?1",
                        params![id, name],
                    )
                    .map_err(sql)?;
                self.person(name)
            }
            None => {
                self.conn
                    .execute(
                        "INSERT INTO people (name, created_at) VALUES (?1, ?2)",
                        params![name, at],
                    )
                    .map_err(sql)?;
                self.person(name)
            }
        }
    }

    pub fn person(&self, name: &str) -> Result<Person> {
        self.conn
            .query_row(
                "SELECT id, name, created_at FROM people WHERE name = ?1 AND removed_at IS NULL",
                [name],
                |row| {
                    Ok(Person {
                        id: row.get(0)?,
                        name: row.get(1)?,
                        created_at: row.get(2)?,
                    })
                },
            )
            .optional()
            .map_err(sql)?
            .ok_or_else(|| Error::not_found(format!("no person named {name} on this server")))
    }

    pub fn people(&self) -> Result<Vec<Person>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, name, created_at FROM people WHERE removed_at IS NULL ORDER BY name",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map([], |row| {
                Ok(Person {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    created_at: row.get(2)?,
                })
            })
            .map_err(sql)?;
        rows.collect::<std::result::Result<_, _>>().map_err(sql)
    }

    // Removing a person revokes every token they hold and every agent
    // session they started. Their past writes keep their name.
    pub fn remove_person(&self, name: &str) -> Result<()> {
        let person = self.person(name)?;
        let at = now();
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        tx.execute(
            "UPDATE people SET removed_at = ?2 WHERE id = ?1",
            params![person.id, at],
        )
        .map_err(sql)?;
        tx.execute(
            "UPDATE tokens SET revoked_at = ?2 WHERE person_id = ?1 AND revoked_at IS NULL",
            params![person.id, at],
        )
        .map_err(sql)?;
        tx.execute(
            "UPDATE sessions SET ended_at = ?2 WHERE person_id = ?1 AND ended_at IS NULL",
            params![person.id, at],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)
    }

    // A new token for a person, shown to the caller once.
    pub fn add_person_token(&self, name: &str, label: &str) -> Result<String> {
        let person = self.person(name)?;
        let secret = token::generate(Kind::Person)?;
        self.conn
            .execute(
                "INSERT INTO tokens (hash, person_id, label, created_at) VALUES (?1, ?2, ?3, ?4)",
                params![token::digest(&secret).as_slice(), person.id, label, now()],
            )
            .map_err(sql)?;
        Ok(secret)
    }

    // A browser's sign-in, made from a person's token. It is a token of its
    // own, so a leaked cookie is not the person's token and ends by itself.
    pub fn add_web_token(&self, by: &Actor) -> Result<String> {
        if by.agent.is_some() {
            return Err(Error::permission(
                "an agent session cannot sign a browser in: use a person's token",
            ));
        }
        let secret = token::generate(Kind::Web)?;
        let at = now();
        self.conn
            .execute(
                "INSERT INTO tokens (hash, person_id, label, created_at, expires_at)
                 VALUES (?1, ?2, 'web sign-in', ?3, ?4)",
                params![
                    token::digest(&secret).as_slice(),
                    by.person_id,
                    at,
                    at + WEB_TTL
                ],
            )
            .map_err(sql)?;
        Ok(secret)
    }

    pub fn tokens(&self) -> Result<Vec<TokenInfo>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT t.id, p.name, t.label, t.session_id, t.created_at, t.expires_at, t.revoked_at
                 FROM tokens t JOIN people p ON p.id = t.person_id ORDER BY t.id",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map([], |row| {
                Ok(TokenInfo {
                    id: row.get(0)?,
                    person: row.get(1)?,
                    label: row.get(2)?,
                    session: row.get(3)?,
                    created_at: row.get(4)?,
                    expires_at: row.get(5)?,
                    revoked: row.get::<_, Option<i64>>(6)?.is_some(),
                })
            })
            .map_err(sql)?;
        rows.collect::<std::result::Result<_, _>>().map_err(sql)
    }

    pub fn revoke_token(&self, id: i64) -> Result<()> {
        let changed = self
            .conn
            .execute(
                "UPDATE tokens SET revoked_at = ?2 WHERE id = ?1 AND revoked_at IS NULL",
                params![id, now()],
            )
            .map_err(sql)?;
        if changed == 0 {
            return Err(Error::not_found(format!("no live token {id}")));
        }
        Ok(())
    }

    // The actor a token stands for, or None when it is unknown, revoked or
    // past its time. A live agent token also marks its session as seen.
    pub fn authenticate(&self, secret: &str) -> Result<Option<Actor>> {
        let Some(kind) = token::kind_of(secret) else {
            return Ok(None);
        };
        let at = now();
        let row: Option<(i64, String, Option<String>)> = self
            .conn
            .query_row(
                "SELECT p.id, p.name, t.session_id FROM tokens t JOIN people p ON p.id = t.person_id
                 WHERE t.hash = ?1 AND t.revoked_at IS NULL AND p.removed_at IS NULL
                   AND (t.expires_at IS NULL OR t.expires_at > ?2)",
                params![token::digest(secret).as_slice(), at],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(sql)?;
        let Some((person_id, person, session)) = row else {
            return Ok(None);
        };
        match (kind, session) {
            (Kind::Person | Kind::Web, None) => Ok(Some(Actor::person(person_id, &person))),
            (Kind::Agent, Some(session)) => {
                let seat = self.live_seat(&session, at)?;
                Ok(seat.map(|seat| Actor {
                    person_id,
                    person,
                    agent: Some(seat),
                }))
            }
            // A token whose prefix does not match how it was made is refused.
            _ => Ok(None),
        }
    }

    fn live_seat(&self, session: &str, at: i64) -> Result<Option<AgentSeat>> {
        let changed = self
            .conn
            .execute(
                "UPDATE sessions SET last_seen_at = ?2 WHERE id = ?1 AND ended_at IS NULL",
                params![session, at],
            )
            .map_err(sql)?;
        if changed == 0 {
            return Ok(None);
        }
        self.conn
            .query_row(
                "SELECT agent, machine, harness_session FROM sessions WHERE id = ?1",
                [session],
                |row| {
                    Ok(AgentSeat {
                        name: row.get(0)?,
                        machine: row.get(1)?,
                        session: session.to_string(),
                        harness_session: row.get(2)?,
                    })
                },
            )
            .optional()
            .map_err(sql)
    }

    // The agent of a session that a person's own client named, as an MCP
    // client names its session on every request after the first. Only the
    // person who started the session may act as it, and only while its
    // token lives.
    pub fn seat_for(&self, by: &Actor, session: &str) -> Result<Option<Actor>> {
        if by.agent.is_some() {
            return Ok(None);
        }
        let at = now();
        let live: Option<i64> = self
            .conn
            .query_row(
                "SELECT s.person_id FROM sessions s JOIN tokens t ON t.session_id = s.id
                 WHERE s.id = ?1 AND s.person_id = ?2 AND s.ended_at IS NULL
                   AND t.revoked_at IS NULL AND (t.expires_at IS NULL OR t.expires_at > ?3)
                 LIMIT 1",
                params![session, by.person_id, at],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql)?;
        if live.is_none() {
            return Ok(None);
        }
        Ok(self.live_seat(session, at)?.map(|seat| Actor {
            person_id: by.person_id,
            person: by.person.clone(),
            agent: Some(seat),
        }))
    }

    // A person starts an agent session and gets its token, which lives for
    // the session's time and dies with the person's access. An agent cannot
    // start another session: its own token is not a person's.
    pub fn start_session(&self, by: &Actor, new: &NewSession) -> Result<(Session, String)> {
        if by.agent.is_some() {
            return Err(Error::permission(
                "an agent session cannot start another one: use a person's token",
            ));
        }
        actor::check_agent_name(&new.agent)?;
        actor::check_machine_name(&new.machine)?;
        if let Some(id) = &new.harness_session {
            actor::check_harness_session(id)?;
        }
        if let Some(project) = &new.project {
            crate::docs::check_part(project)?;
        }
        let ttl = new.ttl.unwrap_or(DEFAULT_AGENT_TTL);
        if !(60..=MAX_AGENT_TTL).contains(&ttl) {
            return Err(Error::invalid(format!(
                "an agent session lives between 60 and {MAX_AGENT_TTL} seconds"
            )));
        }
        let at = now();
        let id = session_id()?;
        let secret = token::generate(Kind::Agent)?;
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        tx.execute(
            "INSERT INTO sessions (id, person_id, agent, machine, harness_session, project, started_at, last_seen_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
            params![
                id,
                by.person_id,
                new.agent,
                new.machine,
                new.harness_session,
                new.project,
                at
            ],
        )
        .map_err(sql)?;
        tx.execute(
            "INSERT INTO tokens (hash, person_id, session_id, label, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                token::digest(&secret).as_slice(),
                by.person_id,
                id,
                format!("{} on {}", new.agent, new.machine),
                at,
                at + ttl
            ],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)?;
        Ok((self.session(&id)?, secret))
    }

    // Ending a session revokes its token. A person may end their own
    // sessions, and an agent its own.
    pub fn end_session(&self, by: &Actor, id: &str) -> Result<()> {
        let session = self.session(id)?;
        let allowed = match by.session_id() {
            Some(own) => own == id,
            None => session.person == by.person,
        };
        if !allowed {
            // Another session of the same person may still run: an agent
            // never ends it, so it cannot take a name from a live agent.
            if by.agent.is_some() && session.person == by.person {
                return Err(Error::permission(format!(
                    "an agent ends only its own session: {} ends {id} with `ag sessions end {id}` in their own terminal, or with End on the session's page under Work, Sessions of the web console",
                    by.person
                )));
            }
            return Err(Error::permission("this session is not yours to end"));
        }
        let at = now();
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        tx.execute(
            "UPDATE sessions SET ended_at = ?2 WHERE id = ?1 AND ended_at IS NULL",
            params![id, at],
        )
        .map_err(sql)?;
        tx.execute(
            "UPDATE tokens SET revoked_at = ?2 WHERE session_id = ?1 AND revoked_at IS NULL",
            params![id, at],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)
    }

    pub fn session(&self, id: &str) -> Result<Session> {
        self.conn
            .query_row(
                &format!("{SESSION_SELECT} WHERE s.id = ?1"),
                [id],
                session_row,
            )
            .optional()
            .map_err(sql)?
            .ok_or_else(|| Error::not_found(format!("no session {id}")))
    }

    // Sessions that have not ended, newest first.
    pub fn live_sessions(&self) -> Result<Vec<Session>> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "{SESSION_SELECT} WHERE s.ended_at IS NULL ORDER BY s.started_at DESC, s.id"
            ))
            .map_err(sql)?;
        let rows = stmt.query_map([], session_row).map_err(sql)?;
        rows.collect::<std::result::Result<_, _>>().map_err(sql)
    }

    pub fn record(
        &self,
        by: &Actor,
        action: &str,
        target: &str,
        commit_id: Option<&str>,
    ) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO events (at, person_id, session_id, actor, action, target, commit_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    now(),
                    by.person_id,
                    by.session_id(),
                    by.to_string(),
                    action,
                    target,
                    commit_id
                ],
            )
            .map_err(sql)?;
        Ok(())
    }

    // The newest events first.
    pub fn events(&self, limit: usize) -> Result<Vec<Event>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, at, actor, action, target, commit_id FROM events ORDER BY id DESC LIMIT ?1",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map([limit as i64], |row| {
                Ok(Event {
                    id: row.get(0)?,
                    at: row.get(1)?,
                    actor: row.get(2)?,
                    action: row.get(3)?,
                    target: row.get(4)?,
                    commit_id: row.get(5)?,
                })
            })
            .map_err(sql)?;
        rows.collect::<std::result::Result<_, _>>().map_err(sql)
    }
}

const SESSION_SELECT: &str =
    "SELECT s.id, p.name, s.agent, s.machine, s.harness_session, s.project,
    s.started_at, s.last_seen_at, s.ended_at, s.worktree, s.branch, s.head, s.placed_at,
    s.state, s.state_note, s.state_at
    FROM sessions s JOIN people p ON p.id = s.person_id";

fn session_row(row: &rusqlite::Row) -> rusqlite::Result<Session> {
    Ok(Session {
        id: row.get(0)?,
        person: row.get(1)?,
        agent: row.get(2)?,
        machine: row.get(3)?,
        harness_session: row.get(4)?,
        project: row.get(5)?,
        started_at: row.get(6)?,
        last_seen_at: row.get(7)?,
        ended_at: row.get(8)?,
        worktree: row.get(9)?,
        branch: row.get(10)?,
        head: row.get(11)?,
        placed_at: row.get(12)?,
        state: row.get(13)?,
        state_note: row.get(14)?,
        state_at: row.get(15)?,
    })
}

fn session_id() -> Result<String> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes)
        .map_err(|e| Error::new(format!("cannot read random bytes for a session id: {e}")))?;
    Ok(format!(
        "s-{}",
        bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
    ))
}

// The database names people and holds token digests: only its owner reads it.
fn restrict(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for suffix in ["", "-wal", "-shm"] {
            let file = std::path::PathBuf::from(format!("{}{suffix}", path.display()));
            let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600));
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_word_matches_itself_and_not_a_like_pattern() {
        assert_eq!(
            like_words(" 50%  a_b c\\d "),
            ["%50\\%%", "%a\\_b%", "%c\\\\d%"]
        );
        assert_eq!(
            like_clause(2, &["t.title", "t.body"]),
            "(t.title LIKE ?1 ESCAPE '\\' OR t.body LIKE ?1 ESCAPE '\\') AND \
             (t.title LIKE ?2 ESCAPE '\\' OR t.body LIKE ?2 ESCAPE '\\')"
        );
        let db = Db::in_memory();
        let ana = {
            db.add_person("Ana").unwrap();
            db.authenticate(&db.add_person_token("Ana", "").unwrap())
                .unwrap()
                .unwrap()
        };
        db.add_task(&ana, "demo", "Ship 50% of it", "").unwrap();
        db.add_task(&ana, "demo", "Ship 500 of it", "").unwrap();
        let found = db.search_tasks(&ana, "50%", 5).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].title, "Ship 50% of it");
    }

    fn session_for(db: &Db, person: &Actor) -> (Session, String) {
        db.start_session(
            person,
            &NewSession {
                agent: "claude".into(),
                machine: "dev".into(),
                harness_session: Some("abc-1".into()),
                project: Some("ag".into()),
                ttl: None,
            },
        )
        .unwrap()
    }

    #[test]
    fn a_person_token_names_the_person() {
        let db = Db::in_memory();
        db.add_person("Ana").unwrap();
        let secret = db.add_person_token("Ana", "mac").unwrap();
        let actor = db.authenticate(&secret).unwrap().unwrap();
        assert_eq!(actor.person, "Ana");
        assert!(actor.agent.is_none());
        assert!(db.authenticate("agp_nope").unwrap().is_none());
        let other = token::generate(Kind::Person).unwrap();
        assert!(db.authenticate(&other).unwrap().is_none());
        assert!(db.add_person("ana").is_err(), "names differ by case only");
    }

    #[test]
    fn an_agent_token_carries_the_chain_and_dies_with_its_session() {
        let db = Db::in_memory();
        db.add_person("Ana").unwrap();
        let person = db
            .authenticate(&db.add_person_token("Ana", "").unwrap())
            .unwrap()
            .unwrap();
        let (session, secret) = session_for(&db, &person);
        let agent = db.authenticate(&secret).unwrap().unwrap();
        assert_eq!(agent.to_string(), "claude, started by Ana, on dev");
        assert_eq!(agent.session_id(), Some(session.id.as_str()));
        assert!(
            db.start_session(&agent, &NewSession::default()).is_err(),
            "an agent cannot start a session"
        );
        assert_eq!(db.live_sessions().unwrap().len(), 1);
        db.end_session(&agent, &session.id).unwrap();
        assert!(db.authenticate(&secret).unwrap().is_none());
        assert!(db.live_sessions().unwrap().is_empty());
    }

    #[test]
    fn only_the_person_who_started_a_session_acts_as_it() {
        let db = Db::in_memory();
        db.add_person("Ana").unwrap();
        db.add_person("Sam").unwrap();
        let ana = db
            .authenticate(&db.add_person_token("Ana", "").unwrap())
            .unwrap()
            .unwrap();
        let sam = db
            .authenticate(&db.add_person_token("Sam", "").unwrap())
            .unwrap()
            .unwrap();
        let (session, secret) = session_for(&db, &ana);
        let seat = db.seat_for(&ana, &session.id).unwrap().unwrap();
        assert_eq!(seat.to_string(), "claude, started by Ana, on dev");
        assert!(db.seat_for(&sam, &session.id).unwrap().is_none());
        assert!(db.seat_for(&ana, "nope").unwrap().is_none());
        let agent = db.authenticate(&secret).unwrap().unwrap();
        assert!(db.seat_for(&agent, &session.id).unwrap().is_none());
        db.end_session(&ana, &session.id).unwrap();
        assert!(db.seat_for(&ana, &session.id).unwrap().is_none());
    }

    #[test]
    fn removing_a_person_revokes_every_token() {
        let db = Db::in_memory();
        db.add_person("Ana").unwrap();
        db.add_person("Sam").unwrap();
        let mine = db.add_person_token("Ana", "").unwrap();
        let person = db.authenticate(&mine).unwrap().unwrap();
        let (_, agent) = session_for(&db, &person);
        let sams = db.add_person_token("Sam", "").unwrap();
        let sam = db.authenticate(&sams).unwrap().unwrap();
        let theirs = db.live_sessions().unwrap()[0].id.clone();
        assert!(db.end_session(&sam, &theirs).is_err());
        db.remove_person("Ana").unwrap();
        assert!(db.authenticate(&mine).unwrap().is_none());
        assert!(db.authenticate(&agent).unwrap().is_none());
        assert!(db.authenticate(&sams).unwrap().is_some());
        assert_eq!(db.people().unwrap().len(), 1);
        db.add_person("Ana").unwrap();
        assert!(
            db.authenticate(&mine).unwrap().is_none(),
            "coming back does not bring old tokens back"
        );
    }

    #[test]
    fn a_web_sign_in_is_its_own_token() {
        let db = Db::in_memory();
        db.add_person("Ana").unwrap();
        let person = db
            .authenticate(&db.add_person_token("Ana", "").unwrap())
            .unwrap()
            .unwrap();
        let cookie = db.add_web_token(&person).unwrap();
        assert!(cookie.starts_with(token::WEB_PREFIX));
        assert_eq!(db.authenticate(&cookie).unwrap().unwrap().person, "Ana");
        let (_, agent) = session_for(&db, &person);
        let agent = db.authenticate(&agent).unwrap().unwrap();
        assert!(db.add_web_token(&agent).is_err());
    }

    #[test]
    fn a_revoked_or_expired_token_is_refused() {
        let db = Db::in_memory();
        db.add_person("Ana").unwrap();
        let secret = db.add_person_token("Ana", "").unwrap();
        let id = db.tokens().unwrap()[0].id;
        db.revoke_token(id).unwrap();
        assert!(db.authenticate(&secret).unwrap().is_none());
        assert!(db.revoke_token(id).is_err());
        let fresh = db.add_person_token("Ana", "").unwrap();
        let person = db.authenticate(&fresh).unwrap().unwrap();
        let (session, agent) = session_for(&db, &person);
        db.conn
            .execute(
                "UPDATE tokens SET expires_at = ?2 WHERE session_id = ?1",
                params![session.id, now() - 1],
            )
            .unwrap();
        assert!(db.authenticate(&agent).unwrap().is_none());
    }

    #[test]
    fn a_version_one_database_gains_the_later_tables() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(FILE);
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(SCHEMA).unwrap();
            conn.pragma_update(None, "user_version", 1).unwrap();
        }
        let db = Db::open(&path).unwrap();
        db.add_person("Ana").unwrap();
        db.grant("Ana", "myapp", Level::Read).unwrap();
        let version: i64 = db
            .conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, VERSION);
        assert_eq!(STEPS.len() as i64, VERSION);
    }

    // A database at version 22 where a note proposal refers to an approval.
    fn before_doc_requests(path: &Path) {
        let conn = Connection::open(path).unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        for (step, at) in STEPS.iter().zip(1..).take(22) {
            conn.execute_batch(step).unwrap();
            conn.pragma_update(None, "user_version", at).unwrap();
        }
        conn.execute_batch(
            "INSERT INTO people (id, name, created_at) VALUES (1, 'Ana', 0);
             INSERT INTO sessions (id, person_id, agent, machine, started_at, last_seen_at)
             VALUES ('s1', 1, 'claude', 'dev', 0, 0);
             INSERT INTO approvals (id, project, kind, subject, person_id, session_id, asked_by,
             state, created_at, expires_at) VALUES
             (4, 'demo', 'merge', 'git push', 1, 's1', 'claude', 'used', 5, 6),
             (7, 'demo', 'note', 'plan', 1, 's1', 'claude', 'pending', 8, 9);
             INSERT INTO note_proposals (id, person_id, name, text, reason, session_id,
             approval_id, state, created_at)
             VALUES (3, 1, 'plan', 'new text', 'why', 's1', 7, 'pending', 8);",
        )
        .unwrap();
    }

    fn enforced(db: &Db) -> bool {
        db.conn
            .pragma_query_value(None, "foreign_keys", |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn many_that_open_an_older_database_at_once_all_go_on() {
        for old in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let path = tmp.path().join("ag.db");
            if old {
                before_doc_requests(&path);
            }
            let start = std::sync::Barrier::new(12);
            let opened: Vec<Result<i64>> = std::thread::scope(|s| {
                let one = || {
                    start.wait();
                    let db = Db::open(&path)?;
                    db.conn
                        .pragma_query_value(None, "user_version", |r| r.get(0))
                        .map_err(sql)
                };
                let all: Vec<_> = (0..12).map(|_| s.spawn(one)).collect();
                all.into_iter().map(|t| t.join().unwrap()).collect()
            });
            for version in opened {
                assert_eq!(version.unwrap(), VERSION);
            }
        }
    }

    #[test]
    fn the_doc_requests_step_keeps_the_approvals_that_other_rows_refer_to() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("ag.db");
        before_doc_requests(&path);
        let db = Db::open(&path).unwrap();
        let count = |query: &str| -> i64 { db.conn.query_row(query, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("PRAGMA user_version"), VERSION);
        assert_eq!(count("SELECT COUNT(*) FROM approvals"), 2);
        assert_eq!(
            count(
                "SELECT COUNT(*) FROM note_proposals p JOIN approvals a ON a.id = p.approval_id
                 WHERE p.id = 3 AND a.id = 7 AND a.kind = 'note' AND a.created_at = 8"
            ),
            1
        );
        assert_eq!(count("SELECT COUNT(*) FROM pragma_foreign_key_check"), 0);
        assert_eq!(
            count(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index'
                 AND name IN ('approvals_state', 'approvals_session', 'doc_requests_doc')"
            ),
            3
        );
        assert!(enforced(&db));
        assert!(
            db.conn
                .execute("DELETE FROM approvals WHERE id = 7", [])
                .is_err(),
            "the note proposal still refers to the table"
        );
    }

    #[test]
    fn a_rebuild_that_leaves_a_row_without_its_target_changes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("ag.db");
        before_doc_requests(&path);
        {
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "foreign_keys", "OFF").unwrap();
            conn.execute("UPDATE note_proposals SET approval_id = 99", [])
                .unwrap();
        }
        let refused = Db::open(&path).err().unwrap().to_string();
        assert!(refused.contains("note_proposals"), "{refused}");
        let conn = Connection::open(&path).unwrap();
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, 22);
        let kept: i64 = conn
            .query_row("SELECT COUNT(*) FROM approvals", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kept, 2);
    }

    #[test]
    fn the_room_names_step_keeps_each_name_for_the_whole_project() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("ag.db");
        {
            let conn = Connection::open(&path).unwrap();
            for (step, at) in STEPS.iter().zip(1..).take(10) {
                conn.execute_batch(step).unwrap();
                conn.pragma_update(None, "user_version", at).unwrap();
            }
            conn.execute_batch(
                "INSERT INTO people (id, name, created_at) VALUES (1, 'Ana', 0);
                 INSERT INTO sessions (id, person_id, agent, machine, started_at, last_seen_at)
                 VALUES ('s1', 1, 'codex', 'dev', 0, 0);
                 INSERT INTO agent_names (project, name, person_id, session_id, wake,
                 may_open_rooms, created_at, bound_at, folder)
                 VALUES ('demo', 'codex', 1, 's1', 'resume', 1, 0, 0, '/src/demo');",
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        let kept: (i64, String, String, i64, String) = db
            .conn
            .query_row(
                "SELECT room_id, session_id, wake, may_open_rooms, folder FROM agent_names
                 WHERE project = 'demo' AND name = 'codex'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
        assert_eq!(
            kept,
            (0, "s1".into(), "resume".into(), 1, "/src/demo".into())
        );
        assert!(db.agent_name("demo", "codex").unwrap().is_some());
    }

    #[test]
    fn the_session_state_step_keeps_the_sessions_and_their_names() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("ag.db");
        {
            let conn = Connection::open(&path).unwrap();
            for (step, at) in STEPS.iter().zip(1..).take(21) {
                conn.execute_batch(step).unwrap();
                conn.pragma_update(None, "user_version", at).unwrap();
            }
            conn.execute_batch(
                "INSERT INTO people (id, name, created_at) VALUES (1, 'Ana', 0);
                 INSERT INTO sessions (id, person_id, agent, machine, project, started_at,
                 last_seen_at) VALUES ('s1', 1, 'claude', 'dev', 'demo', 3, 4);
                 INSERT INTO agent_names (project, name, person_id, session_id, state, state_note,
                 state_at, created_at, bound_at)
                 VALUES ('demo', 'lead', 1, 's1', 'blocked', 'asks a question', 5, 0, 0);",
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        let session = db.session("s1").unwrap();
        assert_eq!((session.started_at, session.last_seen_at), (3, 4));
        assert_eq!((session.state, session.state_note), (None, None));
        let name = db.agent_name("demo", "lead").unwrap().unwrap();
        assert_eq!(name.state.as_deref(), Some("blocked"));
        assert_eq!(name.state_at, Some(5));
    }

    #[test]
    fn the_skills_step_keeps_the_questions_asked_before_it() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("ag.db");
        {
            let conn = Connection::open(&path).unwrap();
            for (step, at) in STEPS.iter().zip(1..).take(6) {
                conn.execute_batch(step).unwrap();
                conn.pragma_update(None, "user_version", at).unwrap();
            }
            conn.execute_batch(
                "INSERT INTO people (id, name, created_at) VALUES (1, 'Ana', 0);
                 INSERT INTO sessions (id, person_id, agent, machine, started_at, last_seen_at)
                 VALUES ('s1', 1, 'claude', 'dev', 0, 0);
                 INSERT INTO approvals (project, kind, subject, person_id, session_id, asked_by,
                 state, created_at, expires_at) VALUES ('demo', 'merge', 'git merge x', 1, 's1',
                 'claude', 'pending', 0, 10);",
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        let kept: (String, String) = db
            .conn
            .query_row("SELECT kind, subject FROM approvals", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(kept, ("merge".to_string(), "git merge x".to_string()));
    }

    #[test]
    fn the_room_approvals_step_keeps_the_questions_and_takes_room_ones() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("ag.db");
        {
            let conn = Connection::open(&path).unwrap();
            for (step, at) in STEPS.iter().zip(1..).take(14) {
                conn.execute_batch(step).unwrap();
                conn.pragma_update(None, "user_version", at).unwrap();
            }
            conn.execute_batch(
                "INSERT INTO people (id, name, created_at) VALUES (1, 'Ana', 0);
                 INSERT INTO sessions (id, person_id, agent, machine, started_at, last_seen_at)
                 VALUES ('s1', 1, 'claude', 'dev', 0, 0);
                 INSERT INTO approvals (project, kind, subject, person_id, session_id, asked_by,
                 state, created_at, expires_at) VALUES ('demo', 'skill', 'add a skill', 1, 's1',
                 'claude', 'denied', 0, 10);",
            )
            .unwrap();
            assert!(
                conn.execute(
                    "INSERT INTO approvals (project, kind, subject, person_id, session_id,
                     asked_by, state, created_at, expires_at)
                     VALUES ('demo', 'room', 'plan', 1, 's1', 'claude', 'pending', 0, 10)",
                    [],
                )
                .is_err()
            );
        }
        let db = Db::open(&path).unwrap();
        db.conn
            .execute(
                "INSERT INTO approvals (project, kind, subject, person_id, session_id, asked_by,
                 state, created_at, expires_at)
                 VALUES ('demo', 'room', 'plan', 1, 's1', 'claude', 'pending', 0, 10)",
                [],
            )
            .unwrap();
        let kinds: Vec<String> = db
            .conn
            .prepare("SELECT kind FROM approvals ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(kinds, ["skill", "room"]);
    }

    #[test]
    fn a_machine_reports_the_skills_it_holds() {
        let db = Db::in_memory();
        db.add_person("Ana").unwrap();
        let ana = db
            .authenticate(&db.add_person_token("Ana", "").unwrap())
            .unwrap()
            .unwrap();
        let rev = "a".repeat(64);
        let both = [
            ("review".to_string(), rev.clone()),
            ("deploy".to_string(), rev.clone()),
        ];
        db.record_skill_syncs(&ana, "mac", "", &both).unwrap();
        db.record_skill_syncs(&ana, "mac", "myapp", &both[..1])
            .unwrap();
        assert_eq!(db.skill_syncs().unwrap().len(), 3);
        // A new report replaces the old one for that machine and scope.
        db.record_skill_syncs(&ana, "mac", "", &both[1..]).unwrap();
        let now = db.skill_syncs().unwrap();
        assert_eq!(now.len(), 2);
        assert_eq!(now[0].skill, "deploy");
        assert_eq!(now[0].person, "Ana");
        let bad = [("review".to_string(), "nothex".to_string())];
        assert!(db.record_skill_syncs(&ana, "mac", "", &bad).is_err());
        assert!(db.record_skill_syncs(&ana, "", "", &both).is_err());
    }

    #[test]
    fn writes_are_logged_with_their_actor() {
        let db = Db::in_memory();
        db.add_person("Ana").unwrap();
        let person = db
            .authenticate(&db.add_person_token("Ana", "").unwrap())
            .unwrap()
            .unwrap();
        let (_, secret) = session_for(&db, &person);
        let agent = db.authenticate(&secret).unwrap().unwrap();
        db.record(
            &agent,
            "comment.reply",
            "projects/ag/docs/plan",
            Some("abc"),
        )
        .unwrap();
        let events = db.events(10).unwrap();
        assert_eq!(events[0].actor, "claude, started by Ana, on dev");
        assert_eq!(events[0].commit_id.as_deref(), Some("abc"));
    }
}

use super::git_dir;
use crate::secrets::keys;
use crate::{Error, Result, git};
use std::path::{Path, PathBuf};

// Vault commits are signed with this Mac's a3t signing key. A pull first
// checks every incoming commit against the signers this Mac already trusts.
pub struct Signing {
    pub key: PathBuf,
    pub approved: PathBuf,
}

impl Signing {
    pub(super) fn git_config(&self) -> Vec<String> {
        vec![
            "-c".into(),
            "gpg.format=ssh".into(),
            "-c".into(),
            format!("user.signingkey={}", self.key.display()),
            "-c".into(),
            "commit.gpgsign=true".into(),
        ]
    }
}

pub(super) fn vault_signing(vault: &Path) -> Result<Option<Signing>> {
    let key = keys::signing_key_path()?;
    // A signers folder deleted here, or by a commit, still counts.
    let committed = || match ref_target(vault, &format!("refs/heads/{}", git::branch(vault)?))? {
        Some(tip) => under_signing(vault, &tip),
        None => Ok(false),
    };
    if !key.exists() && !vault.join("signers").is_dir() && !committed()? {
        return Ok(None);
    }
    if !key.exists() {
        return Err(Error::new(
            "vault: this machine has no signing key yet. Run `ag key init`, then sync again",
        ));
    }
    Ok(Some(Signing {
        key,
        approved: keys::approved_signers_path()?,
    }))
}

// Each incoming commit must be signed by a signer listed at its own parent,
// oldest first. Trust passes down the chain from the tip this Mac last
// verified, so a commit that removes a Mac also stops that Mac's later
// commits. HEAD is no start: a pull by hand can bring a commit into it that
// nothing checked. Only a clone that verified no tip yet starts from HEAD.
pub(super) fn verify_incoming(
    repo: &Path,
    branch: &str,
    fetched: &str,
    signing: &Signing,
    label: &str,
) -> Result<()> {
    let last_verified = git::run(
        repo,
        &["rev-parse", "--verify", "--quiet", &verified_ref(branch)],
    )
    .ok();
    let approved = std::fs::read_to_string(&signing.approved).unwrap_or_default();
    if !git::has_commits(repo) {
        if under_signing(repo, fetched)? {
            report_untrusted(first_untrusted(repo, fetched, &approved, true)?, label)?;
        }
        return Ok(());
    }
    // The remote may only move forward from the tip this Mac last verified.
    // A rewritten history could restart from a point where a revoked Mac was
    // still trusted, so it is refused before any commit is checked.
    if let Some(seen) = &last_verified
        && !git::succeeds(repo, &["merge-base", "--is-ancestor", seen, fetched])
    {
        return Err(Error::new(format!(
            "{label}: the remote history was rewritten since the last sync, so nothing was pulled. Check the vault remote before syncing again"
        )));
    }
    let range = format!("{}..{fetched}", last_verified.as_deref().unwrap_or("HEAD"));
    report_untrusted(first_untrusted(repo, &range, &approved, false)?, label)
}

pub(super) fn verify_first_signing(repo: &Path, fetched: &str, label: &str) -> Result<()> {
    let range = if git::has_commits(repo) {
        format!("HEAD..{fetched}")
    } else {
        fetched.to_string()
    };
    report_untrusted(first_untrusted(repo, &range, "", true)?, label)
}

fn report_untrusted(untrusted: Option<Untrusted>, label: &str) -> Result<()> {
    match untrusted {
        None => Ok(()),
        Some(Untrusted {
            commit,
            merge: true,
        }) => Err(Error::new(format!(
            "{label}: incoming merge commit {} is not allowed in the vault, so nothing was pulled",
            &commit[..commit.len().min(10)]
        ))),
        Some(Untrusted { commit, .. }) => Err(Error::new(format!(
            "{label}: commit {} on the remote has no trusted signature, so nothing was pulled. Secrets now live on the ag server: move them there with `ag migrate --vault`",
            &commit[..commit.len().min(10)]
        ))),
    }
}

struct Untrusted {
    commit: String,
    merge: bool,
}

// The oldest commit of `range` that no trusted signer signed. A signer is
// trusted for a commit when the commit's parent lists it or `extra` names it.
// With `from_first_signer`, a commit with no parent under signing is free:
// that history had no signer to sign it.
fn first_untrusted(
    repo: &Path,
    range: &str,
    extra: &str,
    from_first_signer: bool,
) -> Result<Option<Untrusted>> {
    let commits = git::run(
        repo,
        &["rev-list", "--parents", "--reverse", "--topo-order", range],
    )?;
    let signers_file = TempSigners::create(&git_dir(repo)?)?;
    let mut checked = !from_first_signer;
    for line in commits.lines() {
        let mut parts = line.split_whitespace();
        let Some(commit) = parts.next() else {
            continue;
        };
        let parents: Vec<&str> = parts.collect();
        for parent in &parents {
            if checked {
                break;
            }
            checked = under_signing(repo, parent)?;
        }
        // Sync always rebases. A merge commit could carry a revoked signer on
        // one parent while passing verification against the other.
        if checked && parents.len() > 1 {
            return Ok(Some(Untrusted {
                commit: commit.to_string(),
                merge: true,
            }));
        }
        if !checked {
            continue;
        }
        let mut trusted = match parents.first() {
            Some(parent) => signers_at(repo, parent)?,
            None => String::new(),
        };
        trusted.push_str(extra);
        signers_file.write(&trusted)?;
        let config = format!("gpg.ssh.allowedSignersFile={}", signers_file.0.display());
        if !ssh_signed(repo, commit)
            || !git::succeeds(repo, &["-c", &config, "verify-commit", commit])
        {
            return Ok(Some(Untrusted {
                commit: commit.to_string(),
                merge: false,
            }));
        }
    }
    Ok(None)
}

// From the first commit whose parent is under signing on, every commit to
// push must pass the rule of verify_incoming. This machine's own signer
// counts too: the other machines approved a new one by hand, reading its
// signer from the remote. A commit that fails, as
// one made before this machine had a key, is signed again. With no key it
// stays here and nothing is pushed.
pub(super) fn sign_outgoing(
    repo: &Path,
    base: Option<&str>,
    tip: String,
    machine: &str,
    read_signing: impl Fn() -> Result<Option<Signing>>,
    label: &str,
) -> Result<String> {
    let range = |tip: &str| match base {
        Some(base) => format!("{base}..{tip}"),
        None => tip.to_string(),
    };
    // Most pushes pass on the signers that the vault lists, and a push of
    // nothing passes at once. Only the rest reads this machine's key.
    if first_untrusted(repo, &range(&tip), "", true)?.is_none() {
        return Ok(tip);
    }
    let signing = read_signing();
    let trusted = match &signing {
        Ok(Some(signing)) => {
            let mut trusted = std::fs::read_to_string(&signing.approved).unwrap_or_default();
            trusted.push('\n');
            trusted.push_str(&keys::signer_line(machine, &signing.key)?);
            trusted.push('\n');
            trusted
        }
        _ => String::new(),
    };
    let Some(bad) = first_untrusted(repo, &range(&tip), &trusted, true)? else {
        return Ok(tip);
    };
    let Some(signing) = signing? else {
        return Err(Error::new(format!(
            "{label}: this machine has no signing key, so its commits stay here and nothing was pushed. Run `ag key init`, then sync again"
        )));
    };
    let parent = git::run(
        repo,
        &["rev-parse", "--verify", &format!("{}^", bad.commit)],
    )?;
    // A replay would flatten a merge, so the commits to sign hold none.
    let merge = git::run(
        repo,
        &[
            "rev-list",
            "--merges",
            "-n",
            "1",
            &format!("{parent}..{tip}"),
        ],
    )?;
    if bad.merge || !merge.is_empty() {
        let merge = if bad.merge { bad.commit } else { merge };
        return Err(Error::new(format!(
            "{label}: merge commit {} is not allowed in the vault, so nothing was pushed",
            &merge[..merge.len().min(10)]
        )));
    }
    sign_again(repo, &parent, &signing, label)?;
    let tip = git::run(repo, &["rev-parse", "--verify", "HEAD^{commit}"])?;
    match first_untrusted(repo, &range(&tip), &trusted, true)? {
        None => Ok(tip),
        Some(Untrusted { commit, .. }) => Err(Error::new(format!(
            "{label}: commit {} has no trusted signature, so nothing was pushed",
            &commit[..commit.len().min(10)]
        ))),
    }
}

// Replays each commit after `base` onto its own parent, signed with this
// machine's key. A replay onto the same parent keeps each tree and the order.
// The merge backend keeps a commit that starts empty, whatever backend the
// user's git config picks.
fn sign_again(repo: &Path, base: &str, signing: &Signing, label: &str) -> Result<()> {
    let config = signing.git_config();
    let mut rebase: Vec<&str> = config.iter().map(String::as_str).collect();
    rebase.extend([
        "rebase",
        "--quiet",
        "--merge",
        "--force-rebase",
        "--onto",
        base,
        base,
    ]);
    let Err(e) = git::run(repo, &rebase) else {
        return Ok(());
    };
    let git_dir = git_dir(repo)?;
    if git_dir.join("rebase-merge").exists() || git_dir.join("rebase-apply").exists() {
        let _ = git::run(repo, &["rebase", "--abort"]);
    }
    Err(Error::new(format!(
        "{label}: signing the commits to push failed, so nothing was pushed: {e}"
    )))
}

struct TempSigners(PathBuf);

impl TempSigners {
    fn create(dir: &Path) -> Result<Self> {
        use std::os::unix::fs::OpenOptionsExt;
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let path = dir.join(format!(
            "a3t-signers-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        Ok(TempSigners(path))
    }

    fn write(&self, text: &str) -> Result<()> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&self.0)?;
        file.write_all(text.as_bytes())?;
        Ok(())
    }
}

impl Drop for TempSigners {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

// The commit that a ref names, None when the ref does not exist. A pattern
// of for-each-ref also matches the refs below it, so only the exact name
// counts. A failed read is an error, never a missing ref.
pub(super) fn ref_target(repo: &Path, name: &str) -> Result<Option<String>> {
    let refs = git::run(
        repo,
        &["for-each-ref", "--format=%(refname) %(objectname)", name],
    )?;
    Ok(refs.lines().find_map(|line| {
        let (refname, id) = line.rsplit_once(' ')?;
        (refname == name).then(|| id.to_string())
    }))
}

pub(super) fn verified_ref(branch: &str) -> String {
    format!("refs/a3t/verified/{branch}")
}

// True once a commit in the history of `revision` listed a signer. Only an
// entry under the folder counts: the pathspec `signers/` never matches a
// file named `signers`. A peer with a key verifies every commit, also after
// the last signer is removed, so a vault that was signed once stays signed.
// The signing state of a sync and the push gate both decide with this.
pub(super) fn under_signing(repo: &Path, revision: &str) -> Result<bool> {
    let touched = git::run(
        repo,
        &[
            "rev-list",
            "-n",
            "1",
            "--full-history",
            revision,
            "--",
            "signers/",
        ],
    )?;
    Ok(!touched.is_empty())
}

// A path that the tree lacks lists nothing. A failed read is an error, so
// it can never turn the signing checks off.
fn signers_at(repo: &Path, revision: &str) -> Result<String> {
    let mut out = String::new();
    for path in git::run(repo, &["ls-tree", "--name-only", revision, "signers/"])?.lines() {
        out.push_str(&git::run(repo, &["show", &format!("{revision}:{path}")])?);
        out.push('\n');
    }
    Ok(out)
}

// Only an SSH signature in the commit header counts. Git would also accept
// an OpenPGP signature from the local GPG keyring without reading the
// vault's signer list, and the message could quote the SSH marker.
fn ssh_signed(repo: &Path, commit: &str) -> bool {
    git::run(repo, &["cat-file", "commit", commit]).is_ok_and(|body| {
        body.lines()
            .take_while(|l| !l.is_empty())
            .any(|l| l == "gpgsig -----BEGIN SSH SIGNATURE-----")
    })
}

// An approval only bridges the time until the vault itself lists the new
// signer. Once it does, the local approval goes, so removing a Mac from the
// vault also ends its trust here.
pub(super) fn drop_settled_approvals(repo: &Path, signing: &Signing) -> Result<()> {
    let Ok(approved) = std::fs::read_to_string(&signing.approved) else {
        return Ok(());
    };
    let mut vault_signers = String::new();
    // A file with no approval keeps none, whatever the vault lists.
    let listed = if approved.lines().any(|l| !l.trim().is_empty()) {
        git::run(repo, &["ls-tree", "--name-only", "HEAD", "signers/"]).unwrap_or_default()
    } else {
        String::new()
    };
    for path in listed.lines() {
        vault_signers.push_str(&git::run(repo, &["show", &format!("HEAD:{path}")])?);
        vault_signers.push('\n');
    }
    let kept: String = approved
        .lines()
        .filter(|l| !l.trim().is_empty() && !vault_signers.lines().any(|v| v.trim() == l.trim()))
        .map(|l| format!("{l}\n"))
        .collect();
    if kept != approved {
        crate::fs_util::write_atomic(&signing.approved, kept.as_bytes(), Some(0o600), true)?;
    }
    Ok(())
}

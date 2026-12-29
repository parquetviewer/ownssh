//! Recursive transfers. One file moves with the helpers in `sftp`; anything else
//! needs the tree walked first, so the progress bar has a total it can actually
//! reach and every directory exists before a file is written into it.
//!
//! The walk is the same whether the far side is this machine or another server —
//! only the shape of the destination path differs, which is what `Side` is for.

use crate::local_fs::{self, Arriving, Claimed, ProgressFn};
use crate::sftp::{
    Resume, SftpPool, copy_between, download_file, ensure_remote_dir, is_dir, is_special, join_remote, part_path,
    remote_base, remote_dirname, upload_file,
};
use crate::types::{ConflictPolicy, Progress, ServerConfig, TransferResult, TransferTarget, is_never_transferred};
use crate::unique_name::next_free_name;
use anyhow::Result;
use russh_sftp::client::SftpSession;
use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Local,
    Remote,
}

impl Side {
    fn join(self, dir: &str, name: &str) -> String {
        match self {
            Side::Local => local_fs::join_local(dir, name),
            Side::Remote => join_remote(dir, name),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlanItem {
    pub from: String,
    pub to: String,
    pub size: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    pub files: Vec<PlanItem>,
    /// Directories to create, parents first — an empty one has no file to make it.
    pub dirs: Vec<String>,
    pub bytes: u64,
    /// Targets left where they are: regenerated build junk, sockets and pipes.
    pub skipped: usize,
}

// ---- Planning ----

async fn walk_into(sftp: &SftpSession, from_dir: &str, to_dir: &str, plan: &mut Plan, side: Side) -> Result<()> {
    // Parents are always discovered before their children, so `dirs` stays parents-first
    let mut stack = vec![(from_dir.to_string(), to_dir.to_string())];
    while let Some((from_dir, to_dir)) = stack.pop() {
        plan.dirs.push(to_dir.clone());
        let mut claimed = Claimed::default();
        // A server takes the name as it is; this machine may have to be given another
        let mut place = |name: &str, is_directory: bool| match side {
            Side::Local => side.join(&to_dir, &claimed.claim(name, is_directory)),
            Side::Remote => side.join(&to_dir, name),
        };
        for item in sftp.read_dir(from_dir.clone()).await? {
            let name = item.file_name();
            let from = join_remote(&from_dir, &name);
            let md = item.metadata();

            if md.is_symlink() {
                // A link is carried as the file it points at and never walked into —
                // that is what keeps a link pointing back up its own tree from
                // turning the walk into an endless one.
                match sftp.metadata(from.clone()).await {
                    Ok(target) if !is_dir(&target) && !is_special(&target) => {
                        plan.files.push(PlanItem { from, to: place(&name, false), size: target.len() })
                    }
                    _ => {}
                }
            } else if is_special(&md) {
                // A socket or a pipe has no contents to carry, and reading one never ends
                continue;
            } else if is_dir(&md) {
                // Build junk is left where it is for the same reason an upload leaves
                // it behind: what arrives is bytecode for somebody else's interpreter.
                if is_never_transferred(&name) {
                    continue;
                }
                stack.push((from, place(&name, true)));
            } else {
                plan.files.push(PlanItem { from, to: place(&name, false), size: md.len() });
            }
        }
    }
    Ok(())
}

async fn plan_transfer(
    pool: &SftpPool,
    server: &ServerConfig,
    targets: &[(String, String)],
    side: Side,
) -> Result<Plan> {
    let targets = targets.to_vec();
    pool.with_sftp(server, move |sftp| {
        let targets = targets.clone();
        async move {
            let mut plan = Plan::default();
            for (from, to) in &targets {
                // One picked on its own is turned away too, so selecting it explicitly
                // does not quietly do what walking into it refuses to.
                if is_never_transferred(&remote_base(from)) {
                    plan.skipped += 1;
                    continue;
                }
                let st = sftp.metadata(from.clone()).await?;
                if is_special(&st) {
                    plan.skipped += 1;
                } else if is_dir(&st) {
                    walk_into(&sftp, from, to, &mut plan, side).await?;
                } else {
                    plan.files.push(PlanItem { from: from.clone(), to: to.clone(), size: st.len() });
                }
            }
            plan.bytes = plan.files.iter().map(|f| f.size).sum();
            Ok(plan)
        }
    })
    .await
}

/// What downloading `targets` (remote, local) would write on this machine.
pub async fn plan_download(pool: &SftpPool, server: &ServerConfig, targets: &[(String, String)]) -> Result<Plan> {
    plan_transfer(pool, server, targets, Side::Local).await
}

/// What copying `targets` (from, to) would write on another server.
pub async fn plan_remote_copy(pool: &SftpPool, server: &ServerConfig, targets: &[(String, String)]) -> Result<Plan> {
    plan_transfer(pool, server, targets, Side::Remote).await
}

// ---- Running ----

/// The bar is measured against the plan, and the plan was made before anything
/// moved. A file that grew in between still reports its real bytes, so the
/// running figure is held at the total rather than sailing past 100%.
fn report(on_progress: &ProgressFn, plan_bytes: u64, transferred: u64, file: &str) {
    on_progress(Progress { transferred: transferred.min(plan_bytes), total: plan_bytes, current_file: file.to_string() });
}

/// Runs a download. Progress names the file that is moving right now, relative
/// to `relative_to`, so a folder reports `releases/nginx.conf` rather than the
/// whole path from the drive root.
pub async fn run_download(
    pool: &SftpPool,
    server: &ServerConfig,
    plan: &Plan,
    relative_to: &str,
    on_progress: ProgressFn,
) -> Result<()> {
    for dir in &plan.dirs {
        tokio::fs::create_dir_all(local_fs::native(dir)).await?;
    }

    let plan = Arc::new(plan.clone());
    let relative_to = relative_to.trim_end_matches('/').to_string();
    let progress = on_progress.clone();
    let cursor = Cursor::default();
    let result = pool
        .with_sftp_resilient(server, cursor.on_retry(&progress, plan.bytes), |sftp| {
            let (plan, relative_to, progress, cursor) = (plan.clone(), relative_to.clone(), progress.clone(), cursor.clone());
            async move {
                // After a reconnect this carries on with the file it was in the middle of
                while let Some((index, base)) = cursor.next(plan.files.len()) {
                    let file = &plan.files[index];
                    let label = file.to.strip_prefix(&format!("{relative_to}/")).unwrap_or(&file.to).to_string();
                    let mut moved = 0u64;
                    let (pr, pb, lb) = (&progress, plan.bytes, &label);
                    download_file(&sftp, &file.from, Path::new(&file.to), &cursor.resume, &mut |n| {
                        moved += n;
                        report(pr, pb, base + moved, lb);
                    })
                    .await?;
                    // Counted from the plan rather than from what arrived: a file that grew
                    // since the walk would otherwise push the running total past the bar.
                    cursor.finished(file.size);
                    report(&progress, plan.bytes, base + file.size, &label);
                }
                report(&progress, plan.bytes, plan.bytes, "");
                Ok(())
            }
        })
        .await;
    if result.is_err() {
        // Given up on: nothing half-written stays behind
        if let Some((index, _)) = cursor.next(plan.files.len()) {
            let _ = tokio::fs::remove_file(part_path(Path::new(&plan.files[index].to))).await;
        }
    }
    result
}

/// Where a transfer is, kept across the reconnects of one run: the file it is at,
/// the bytes of the files before it, and how far into this one it got.
#[derive(Clone, Default)]
struct Cursor {
    at: Arc<Mutex<(usize, u64)>>,
    resume: Resume,
}

impl Cursor {
    /// The file to do now and the bytes done before it, or None when all are done.
    fn next(&self, files: usize) -> Option<(usize, u64)> {
        let (index, base) = *self.at.lock().unwrap();
        (index < files).then_some((index, base))
    }

    fn finished(&self, size: u64) {
        let mut at = self.at.lock().unwrap();
        *at = (at.0 + 1, at.1 + size);
        self.resume.set(0);
    }

    /// Tells the progress row that the link dropped and a reconnect is coming.
    fn on_retry(&self, progress: &ProgressFn, total: u64) -> impl Fn(usize, usize) + Send + Sync + 'static {
        let (cursor, progress) = (self.clone(), progress.clone());
        move |n, of| {
            let done = cursor.at.lock().unwrap().1 + cursor.resume.at();
            report(&progress, total, done, &format!("Connection lost — reconnecting ({n}/{of})…"));
        }
    }
}

/// Copies between two servers by relaying through this machine.
///
/// The pool hands out one shared handle per server rather than an exclusive
/// one, so a copy between two directories of the *same* server ends up reading
/// and writing over a single connection, which SSH multiplexes. It still costs
/// a round trip through here; there is no server-side copy to ask for.
pub async fn run_remote_copy(
    pool: &SftpPool,
    source: &ServerConfig,
    target: &ServerConfig,
    plan: &Plan,
    relative_to: &str,
    on_progress: ProgressFn,
) -> Result<()> {
    let plan = Arc::new(plan.clone());
    let relative_to = relative_to.trim_end_matches('/').to_string();
    let source = source.clone();
    // The same machine can be saved twice, under two names
    let one_server = source.host == target.host && source.port == target.port;
    let progress = on_progress.clone();
    let cursor = Cursor::default();

    // Either end can drop; whichever does, the copy reconnects and carries on
    pool.with_sftp_resilient(target, cursor.on_retry(&progress, plan.bytes), |dst| {
        let (plan, relative_to, source, progress, cursor) =
            (plan.clone(), relative_to.clone(), source.clone(), progress.clone(), cursor.clone());
        let pool_ref = pool;
        async move {
            for dir in &plan.dirs {
                ensure_remote_dir(&dst, dir).await?;
            }
            pool_ref
                .with_sftp(&source, |src| {
                    let (plan, relative_to, progress, cursor, dst) =
                        (plan.clone(), relative_to.clone(), progress.clone(), cursor.clone(), dst.clone());
                    async move {
                        while let Some((index, base)) = cursor.next(plan.files.len()) {
                            let file = &plan.files[index];
                            // Writing a file over itself would empty it first
                            if one_server && file.from == file.to {
                                cursor.finished(file.size);
                                continue;
                            }
                            ensure_remote_dir(&dst, &remote_dirname(&file.to)).await?;
                            let label = file
                                .to
                                .strip_prefix(&format!("{relative_to}/"))
                                .map(str::to_string)
                                .unwrap_or_else(|| remote_base(&file.to));
                            let mut sent = 0u64;
                            let (pr, pb, lb) = (&progress, plan.bytes, &label);
                            copy_between(&src, &dst, &file.from, &file.to, &cursor.resume, &mut |n| {
                                sent += n;
                                report(pr, pb, base + sent, lb);
                            })
                            .await?;
                            cursor.finished(file.size);
                            report(&progress, plan.bytes, base + file.size, &label);
                        }
                        report(&progress, plan.bytes, plan.bytes, "");
                        Ok(())
                    }
                })
                .await
        }
    })
    .await
}

// ---- Uploads (files and folders from this machine) ----

struct UploadJob {
    from: std::path::PathBuf,
    to: String,
    size: u64,
}

/// What uploading `source` as `dest` would send, and the directories it needs.
fn plan_upload(source: &Path, dest: &str, files: &mut Vec<UploadJob>, dirs: &mut Vec<String>) -> Result<()> {
    for item in local_fs::walk(source)? {
        let to = item.inside.iter().fold(dest.to_string(), |p, part| join_remote(&p, part));
        if item.is_dir {
            dirs.push(to);
        } else {
            files.push(UploadJob { from: item.path, to, size: item.size });
        }
    }
    Ok(())
}

/// Uploads `sources` into `remote_dir`, each under the name given in `names`.
pub async fn upload_paths(
    pool: &SftpPool,
    server: &ServerConfig,
    sources: &[String],
    names: &[String],
    remote_dir: &str,
    on_progress: ProgressFn,
) -> Result<()> {
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    for (src, name) in sources.iter().zip(names) {
        plan_upload(&local_fs::native(src), &join_remote(remote_dir, name), &mut files, &mut dirs)?;
    }
    let total: u64 = files.iter().map(|f| f.size).sum();
    let files = Arc::new(files);
    let dirs = Arc::new(dirs);
    let remote_dir = remote_dir.trim_end_matches('/').to_string();
    let cursor = Cursor::default();

    pool.with_sftp_resilient(server, cursor.on_retry(&on_progress, total), move |sftp| {
        let (files, dirs, progress, remote_dir, cursor) =
            (files.clone(), dirs.clone(), on_progress.clone(), remote_dir.clone(), cursor.clone());
        async move {
            for dir in dirs.iter() {
                ensure_remote_dir(&sftp, dir).await?;
            }
            while let Some((index, base)) = cursor.next(files.len()) {
                let file = &files[index];
                let label = file.to.strip_prefix(&format!("{remote_dir}/")).unwrap_or(&file.to).to_string();
                let mut sent = 0u64;
                let (pr, lb) = (&progress, &label);
                upload_file(&sftp, &file.from, &file.to, &cursor.resume, &mut |n| {
                    sent += n;
                    report(pr, total, base + sent, lb);
                })
                .await?;
                cursor.finished(file.size);
            }
            report(&progress, total, total, "");
            Ok(())
        }
    })
    .await
}

// ---- Choosing the name each target lands under ----

/// Applies the policy against a local directory, returning (remote, local) pairs
/// and how many were skipped.
pub fn resolve_local_destinations(
    dir: &str,
    targets: &[TransferTarget],
    policy: ConflictPolicy,
) -> (Vec<(String, String)>, usize) {
    let names = targets.iter().map(|t| (local_fs::safe_name(&remote_base(&t.path)), t.is_directory));
    let (names, skipped) = local_names(dir, names, policy);
    let resolved = targets
        .iter()
        .zip(names)
        .filter_map(|(t, name)| Some((t.path.clone(), local_fs::join_local(dir, &name?))))
        .collect();
    (resolved, skipped)
}

/// The name each arrival gets in the local folder `dir`, None for one that is
/// skipped, and how many were.
///
/// The policy is about what was there before. Arrivals never replace each other: they
/// can come from different folders with one name, and nothing of the kind was asked.
/// That goes for those of another transfer that is still running, too.
fn local_names(dir: &str, names: impl Iterator<Item = (String, bool)>, policy: ConflictPolicy) -> (Vec<Option<String>>, usize) {
    let mut claimed = Claimed::default();
    let mut skipped = 0;
    let names = names
        .map(|(name, is_directory)| {
            let path = local_fs::join_local(dir, &name);
            let arriving = local_fs::is_arriving(&path);
            let there = arriving || local_fs::exists(&path);
            if there && policy == ConflictPolicy::Skip {
                skipped += 1;
                return None;
            }
            let name = if arriving || claimed.has(&name) || (there && policy == ConflictPolicy::KeepBoth) {
                local_fs::unique_name(dir, &name, is_directory, &claimed)
            } else {
                name
            };
            claimed.add(&name);
            Some(name)
        })
        .collect();
    (names, skipped)
}

/// Same, against the names already present in a remote directory. The targets may be
/// on another server or on this machine.
pub fn resolve_remote_destinations(
    taken: &mut HashSet<String>,
    dest_dir: &str,
    targets: &[TransferTarget],
    policy: ConflictPolicy,
) -> (Vec<(String, String)>, usize) {
    let mut pairs = Vec::new();
    let mut skipped = 0;
    let mut claimed: HashSet<String> = HashSet::new();
    for target in targets {
        let name = remote_base(&target.path);
        let mut final_name = name.clone();
        if claimed.contains(&name) {
            // Two arrivals with one name, from different folders: neither replaces the other
            final_name = next_free_name(&name, target.is_directory, |c| taken.contains(c));
        } else if taken.contains(&name) {
            if policy == ConflictPolicy::Skip {
                skipped += 1;
                continue;
            }
            if policy == ConflictPolicy::KeepBoth {
                final_name = next_free_name(&name, target.is_directory, |c| taken.contains(c));
            }
        }
        // Claimed as we go, so two arrivals wanting the same "(2)" cannot collide
        taken.insert(final_name.clone());
        claimed.insert(final_name.clone());
        pairs.push((target.path.clone(), join_remote(dest_dir, &final_name)));
    }
    (pairs, skipped)
}

// ---- High level entry points the UI calls ----

/// Held while names are chosen on this machine and until they are marked as taken, so
/// that two transfers starting together do not settle on the same ones.
static NAMING: Mutex<()> = Mutex::new(());

pub async fn download_to(
    pool: &SftpPool,
    server: &ServerConfig,
    targets: &[TransferTarget],
    dest_dir: &str,
    policy: ConflictPolicy,
    on_progress: ProgressFn,
) -> Result<TransferResult> {
    let (resolved, skipped, _arriving) = {
        let _turn = NAMING.lock().unwrap();
        let (resolved, skipped) = resolve_local_destinations(dest_dir, targets, policy);
        let arriving = Arriving::new(resolved.iter().map(|(_, to)| to));
        (resolved, skipped, arriving)
    };
    if resolved.is_empty() {
        return Ok(TransferResult { saved: 0, skipped });
    }
    let plan = plan_download(pool, server, &resolved).await?;
    run_download(pool, server, &plan, dest_dir, on_progress).await?;
    // What the plan refused as build junk counts as skipped, not saved
    Ok(TransferResult { saved: resolved.len() - plan.skipped, skipped: skipped + plan.skipped })
}

/// Single file to a path the user chose in a Save dialog.
pub async fn download_single(
    pool: &SftpPool,
    server: &ServerConfig,
    remote: &str,
    local_path: &str,
    on_progress: ProgressFn,
) -> Result<TransferResult> {
    let local_path = local_path.to_string();
    let _arriving = {
        let _turn = NAMING.lock().unwrap();
        if local_fs::is_arriving(&local_path) {
            anyhow::bail!("{} is still being downloaded", local_fs::base_local(&local_path));
        }
        Arriving::new(std::iter::once(&local_path))
    };
    let plan = plan_download(pool, server, &[(remote.to_string(), local_path.clone())]).await?;
    let dir = local_fs::to_display_path(Path::new(&local_path).parent().unwrap_or(Path::new("")));
    run_download(pool, server, &plan, &dir, on_progress).await?;
    Ok(TransferResult { saved: if plan.skipped > 0 { 0 } else { 1 }, skipped: plan.skipped })
}

/// Server to server. SFTP cannot tell one host to hand bytes to another, so the
/// copy is relayed through here; what this decides first is the name each target
/// lands under, which needs the destination listing the conflict prompt used.
pub async fn copy_remote(
    pool: &SftpPool,
    source: &ServerConfig,
    targets: &[TransferTarget],
    target_server: &ServerConfig,
    dest_dir: &str,
    policy: ConflictPolicy,
    on_progress: ProgressFn,
) -> Result<TransferResult> {
    let mut taken: HashSet<String> =
        pool.list(target_server, dest_dir).await?.into_iter().map(|e| e.name).collect();
    let (pairs, skipped) = resolve_remote_destinations(&mut taken, dest_dir, targets, policy);
    if pairs.is_empty() {
        return Ok(TransferResult { saved: 0, skipped });
    }
    let plan = plan_remote_copy(pool, source, &pairs).await?;
    run_remote_copy(pool, source, target_server, &plan, dest_dir, on_progress).await?;
    Ok(TransferResult { saved: pairs.len() - plan.skipped, skipped: skipped + plan.skipped })
}

/// Files and folders of this machine into `dest_dir` on a server. One listing decides
/// every name; without it nothing is sent, as it could land on what is already there.
pub async fn upload_to(
    pool: &SftpPool,
    server: &ServerConfig,
    sources: &[String],
    dest_dir: &str,
    policy: ConflictPolicy,
    on_progress: ProgressFn,
) -> Result<TransferResult> {
    let mut taken: HashSet<String> = pool.list(server, dest_dir).await?.into_iter().map(|e| e.name).collect();
    let targets: Vec<TransferTarget> =
        sources.iter().map(|p| TransferTarget { path: p.clone(), is_directory: local_fs::is_directory(p) }).collect();
    let (pairs, skipped) = resolve_remote_destinations(&mut taken, dest_dir, &targets, policy);
    if pairs.is_empty() {
        return Ok(TransferResult { saved: 0, skipped });
    }
    let (kept, names): (Vec<String>, Vec<String>) = pairs.into_iter().map(|(from, to)| (from, remote_base(&to))).unzip();
    upload_paths(pool, server, &kept, &names, dest_dir, on_progress).await?;
    Ok(TransferResult { saved: kept.len(), skipped })
}

/// OS files dropped onto a local pane — a plain copy, same conflict rules.
pub async fn copy_into_local(
    dest_dir: &str,
    sources: &[String],
    policy: ConflictPolicy,
    on_progress: ProgressFn,
) -> Result<TransferResult> {
    if let Some(folder) = sources.iter().find(|s| local_fs::is_directory(s) && local_fs::is_inside(dest_dir, s)) {
        anyhow::bail!("{} cannot be copied into itself", local_fs::base_local(folder));
    }
    let arriving = sources.iter().map(|s| (local_fs::base_local(s), local_fs::is_directory(s)));
    let (kept, names, skipped, _arriving) = {
        let _turn = NAMING.lock().unwrap();
        let (resolved, skipped) = local_names(dest_dir, arriving, policy);
        let (kept, names): (Vec<String>, Vec<String>) =
            sources.iter().zip(resolved).filter_map(|(source, name)| Some((source.clone(), name?))).unzip();
        let paths: Vec<String> = names.iter().map(|n| local_fs::join_local(dest_dir, n)).collect();
        (kept, names, skipped, Arriving::new(paths.iter()))
    };
    if kept.is_empty() {
        return Ok(TransferResult { saved: 0, skipped });
    }
    local_fs::copy_into(&kept, dest_dir, &names, on_progress).await?;
    Ok(TransferResult { saved: kept.len(), skipped })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(path: &str, dir: bool) -> TransferTarget {
        TransferTarget { path: path.into(), is_directory: dir }
    }

    #[test]
    fn remote_keep_both_claims_names_as_it_goes() {
        let mut taken: HashSet<String> = ["a.txt".to_string()].into();
        let targets = [t("/x/a.txt", false), t("/y/a.txt", false)];
        let (pairs, skipped) = resolve_remote_destinations(&mut taken, "/dst", &targets, ConflictPolicy::KeepBoth);
        assert_eq!(skipped, 0);
        assert_eq!(pairs[0].1, "/dst/a (2).txt");
        assert_eq!(pairs[1].1, "/dst/a (3).txt");
    }

    #[test]
    fn remote_skip_and_replace() {
        let mut taken: HashSet<String> = ["a.txt".to_string()].into();
        let targets = [t("/x/a.txt", false), t("/x/b.txt", false)];
        let (pairs, skipped) = resolve_remote_destinations(&mut taken.clone(), "/dst", &targets, ConflictPolicy::Skip);
        assert_eq!((pairs.len(), skipped), (1, 1));
        let (pairs, skipped) = resolve_remote_destinations(&mut taken, "/dst", &targets, ConflictPolicy::Replace);
        assert_eq!((pairs[0].1.as_str(), skipped), ("/dst/a.txt", 0));
    }

    #[test]
    fn local_destinations_follow_the_policy() {
        let dir = tempfile::tempdir().unwrap();
        let d = local_fs::to_display_path(dir.path());
        std::fs::write(dir.path().join("a.txt"), "").unwrap();
        let targets = [t("/r/a.txt", false), t("/r/b.txt", false)];
        let (p, s) = resolve_local_destinations(&d, &targets, ConflictPolicy::Skip);
        assert_eq!((p.len(), s), (1, 1));
        let (p, _) = resolve_local_destinations(&d, &targets, ConflictPolicy::KeepBoth);
        assert!(p[0].1.ends_with("a (2).txt"));
        let (p, _) = resolve_local_destinations(&d, &targets, ConflictPolicy::Replace);
        assert!(p[0].1.ends_with("/a.txt"));
    }

    /// "Keep both" for `a (2).txt` and `a.txt` where only `a.txt` is there already: the
    /// first takes its own name, and the second must not settle on the same one.
    #[test]
    fn arrivals_never_share_a_local_name() {
        let dir = tempfile::tempdir().unwrap();
        let d = local_fs::to_display_path(dir.path());
        std::fs::write(dir.path().join("a.txt"), "").unwrap();
        let targets = [t("/r/a (2).txt", false), t("/r/a.txt", false)];
        let (p, _) = resolve_local_destinations(&d, &targets, ConflictPolicy::KeepBoth);
        assert_ne!(p[0].1, p[1].1);

        // From two folders with one name each, where nothing was in the way
        let targets = [t("/x/new.txt", false), t("/y/new.txt", false)];
        let (p, _) = resolve_local_destinations(&d, &targets, ConflictPolicy::Replace);
        assert_ne!(p[0].1, p[1].1);
        let (p, _) = resolve_remote_destinations(&mut HashSet::new(), "/dst", &targets, ConflictPolicy::Replace);
        assert_ne!(p[0].1, p[1].1);
    }

    #[test]
    fn upload_plan_leaves_build_junk_at_any_depth() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("proj");
        std::fs::create_dir_all(root.join("src/__pycache__")).unwrap();
        std::fs::create_dir_all(root.join("node_modules/x")).unwrap();
        std::fs::create_dir_all(root.join("build")).unwrap();
        std::fs::write(root.join("src/app.py"), "abc").unwrap();
        std::fs::write(root.join("src/__pycache__/app.pyc"), "zzz").unwrap();
        std::fs::write(root.join("build/out.bin"), "12").unwrap();

        let (mut files, mut dirs) = (Vec::new(), Vec::new());
        plan_upload(&root, "/srv/proj", &mut files, &mut dirs).unwrap();
        let mut targets: Vec<_> = files.iter().map(|f| f.to.clone()).collect();
        targets.sort();
        // `build` could be real data, so it still moves
        assert_eq!(targets, ["/srv/proj/build/out.bin", "/srv/proj/src/app.py"]);
        assert!(dirs.contains(&"/srv/proj/build".to_string()));
        assert!(!dirs.iter().any(|d| d.contains("node_modules") || d.contains("__pycache__")));
    }
}

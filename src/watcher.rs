use crate::store::Store;
use crate::types::Event;
use notify_debouncer_full::notify::{RecommendedWatcher, RecursiveMode};
use notify_debouncer_full::{DebounceEventResult, Debouncer, RecommendedCache, new_debouncer};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast;

const SKIP_DIRS: &[&str] = &["node_modules", "target"];

pub type WatcherHandle = Debouncer<RecommendedWatcher, RecommendedCache>;

fn skipped_component(name: &str) -> bool {
    name.starts_with('.') || SKIP_DIRS.contains(&name)
}

fn rel_path(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    let mut parts = Vec::new();
    for c in rel.components() {
        let s = c.as_os_str().to_str()?;
        if skipped_component(s) {
            return None;
        }
        parts.push(s);
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

fn is_markdown(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("md"))
}

fn ingest(store: &Store, tx: &broadcast::Sender<Event>, root: &Path, path: &Path) {
    let Some(rel) = rel_path(root, path) else {
        return;
    };
    let content = match std::fs::read_to_string(path) {
        Ok(content) => content,
        Err(e) => {
            tracing::warn!(path = %rel, error = %e, "could not read markdown");
            return;
        }
    };
    match store.record_snapshot(&rel, &content) {
        Ok(Some(res)) => {
            tracing::info!(path = %rel, seq = res.seq, "revision recorded");
            let _ = tx.send(Event::RevisionCreated {
                path: rel,
                seq: res.seq,
            });
            for thread in res.changed_threads {
                let _ = tx.send(Event::ThreadUpdated { thread });
            }
        }
        Ok(None) => {}
        Err(e) => tracing::warn!(path = %rel, error = %e, "snapshot failed"),
    }
}

fn scan_dir(store: &Store, tx: &broadcast::Sender<Event>, root: &Path, dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name();
        if name.to_str().is_none_or(skipped_component) {
            continue;
        }
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            scan_dir(store, tx, root, &path);
        } else if is_markdown(&path) {
            ingest(store, tx, root, &path);
        }
    }
}

fn reconcile_deleted(store: &Store, tx: &broadcast::Sender<Event>, root: &Path) {
    let paths = match store.paths() {
        Ok(paths) => paths,
        Err(e) => {
            tracing::warn!(error = %e, "could not list watched files");
            return;
        }
    };
    for rel in paths {
        match root.join(&rel).metadata() {
            Ok(meta) if meta.is_file() => continue,
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                tracing::warn!(path = %rel, error = %e, "could not check watched file");
                continue;
            }
            _ => {}
        }
        match store.mark_deleted(&rel) {
            Ok(true) => {
                let _ = tx.send(Event::FileDeleted { path: rel });
            }
            Ok(false) => {}
            Err(e) => tracing::warn!(path = %rel, error = %e, "could not mark file deleted"),
        }
    }
}

fn handle_paths(
    store: &Store,
    tx: &broadcast::Sender<Event>,
    root: &Path,
    paths: HashSet<PathBuf>,
) {
    let mut needs_reconcile = false;
    for path in paths {
        if rel_path(root, &path).is_none() {
            continue;
        }
        if path.is_dir() {
            scan_dir(store, tx, root, &path);
        } else if is_markdown(&path) {
            if path.is_file() {
                ingest(store, tx, root, &path);
            } else {
                needs_reconcile = true;
            }
        } else if !path.exists() {
            needs_reconcile = true;
        }
    }
    if needs_reconcile {
        reconcile_deleted(store, tx, root);
    }
}

pub fn start(
    store: Arc<Store>,
    root: PathBuf,
    tx: broadcast::Sender<Event>,
) -> anyhow::Result<WatcherHandle> {
    scan_dir(&store, &tx, &root, &root);
    reconcile_deleted(&store, &tx, &root);

    let watched = root.clone();
    let mut debouncer = new_debouncer(
        Duration::from_millis(300),
        None,
        move |res: DebounceEventResult| match res {
            Ok(events) => {
                let paths: HashSet<PathBuf> =
                    events.into_iter().flat_map(|e| e.event.paths).collect();
                handle_paths(&store, &tx, &watched, paths);
            }
            Err(errors) => {
                for e in errors {
                    tracing::warn!(error = %e, "watch error");
                }
            }
        },
    )?;
    debouncer.watch(&root, RecursiveMode::Recursive)?;
    Ok(debouncer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_hidden_and_build_dirs() {
        let root = Path::new("/w");
        assert_eq!(
            rel_path(root, Path::new("/w/docs/a.md")).as_deref(),
            Some("docs/a.md")
        );
        assert!(rel_path(root, Path::new("/w/.galley/a.md")).is_none());
        assert!(rel_path(root, Path::new("/w/node_modules/x/a.md")).is_none());
        assert!(rel_path(root, Path::new("/w/target/a.md")).is_none());
        assert!(rel_path(root, Path::new("/w/.git/a.md")).is_none());
        assert!(rel_path(root, Path::new("/other/a.md")).is_none());
    }
}

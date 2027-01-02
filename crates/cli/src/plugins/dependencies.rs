//! App and plugin source dependencies, with optional legacy package metadata.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::workflow::request::{LockfilePolicy, NetworkPolicy, ResolutionPolicy};

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
enum Source {
    Builtin(String),
    Local(Local),
    Git(Git),
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Local {
    path: PathBuf,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Git {
    git: String,
    tag: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
struct LockedGit {
    git: String,
    tag: String,
    revision: String,
    #[serde(default)]
    dependencies: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
struct Lock {
    version: u32,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    roots: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    graph: BTreeMap<String, BTreeSet<String>>,
    #[serde(default)]
    packages: BTreeMap<String, LockedGit>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum LockFile {
    Current(Lock),
    Legacy(BTreeMap<String, LockedGit>),
}

pub(crate) struct Resolver<'a> {
    root: &'a Path,
    refresh: Option<Option<&'a str>>,
    policy: ResolutionPolicy,
    lock_exists: bool,
    locked_lock: Option<Lock>,
    locked: BTreeMap<String, LockedGit>,
    next_lock: BTreeMap<String, LockedGit>,
    sources: BTreeMap<String, (Source, PathBuf, PathBuf)>,
    edges: BTreeMap<PathBuf, BTreeMap<String, PathBuf>>,
}

impl<'a> Resolver<'a> {
    pub(crate) fn new(
        root: &'a Path,
        refresh: Option<Option<&'a str>>,
        policy: ResolutionPolicy,
    ) -> Result<Self> {
        if policy.lockfile == LockfilePolicy::Frozen && refresh.is_some() {
            bail!("Cannot refresh dependencies while running with --frozen");
        }
        let lock_path = root.join("impasto.lock");
        let (lock_exists, locked_lock, locked) = match fs::read_to_string(&lock_path) {
            Ok(text) => match toml::from_str::<LockFile>(&text)
                .with_context(|| format!("Parse {}", lock_path.display()))?
            {
                LockFile::Current(lock) if lock.version == 2 => {
                    let packages = lock.packages.clone();
                    (true, Some(lock), packages)
                }
                LockFile::Current(lock) => {
                    bail!("Unsupported impasto.lock version {}", lock.version)
                }
                LockFile::Legacy(locked) => (true, None, locked),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                (false, None, BTreeMap::new())
            }
            Err(error) => return Err(error.into()),
        };
        if locked.values().any(|entry| {
            !matches!(entry.revision.len(), 40 | 64)
                || !entry.revision.bytes().all(|byte| byte.is_ascii_hexdigit())
        }) {
            bail!("impasto.lock contains an invalid Git revision");
        }
        Ok(Self {
            root,
            refresh,
            policy,
            lock_exists,
            locked_lock,
            locked,
            next_lock: BTreeMap::new(),
            sources: BTreeMap::new(),
            edges: BTreeMap::new(),
        })
    }

    pub(crate) fn dependencies(&mut self, owner: &Path) -> Result<BTreeMap<String, PathBuf>> {
        let Some(path) = ["app.toml", "plugin.toml"]
            .into_iter()
            .map(|name| owner.join(name))
            .find(|path| path.is_file())
        else {
            return Ok(BTreeMap::new());
        };
        #[derive(Deserialize)]
        struct Manifest {
            #[serde(default)]
            dependencies: BTreeMap<String, Source>,
        }
        let manifest: Manifest = toml::from_str(&fs::read_to_string(&path)?)
            .with_context(|| format!("Parse {}", path.display()))?;
        let mut resolved = BTreeMap::new();
        for (name, mut source) in manifest.dependencies {
            if !crate::plugins::valid_package_name(&name) {
                bail!("Invalid Impasto package name {name:?}");
            }
            if let Source::Local(local) = &mut source {
                let location = owner.join(&local.path);
                local.path = location.canonicalize().with_context(|| {
                    format!("Resolve path for dependency {name}: {}", location.display())
                })?;
            }
            if let Some((previous, path, previous_owner)) = self.sources.get(&name) {
                if previous != &source {
                    bail!(
                        "Conflicting sources for dependency {name}. {} declares {previous:?} and {} declares {source:?}",
                        previous_owner.display(),
                        owner.display()
                    );
                }
                resolved.insert(name, path.clone());
                continue;
            }
            let location = match &source {
                Source::Builtin(kind) if kind == "builtin" => bail!(
                    "Builtin dependency source is no longer supported for {name}; official packages are distributed separately from the SDK. Declare {name} with an explicit {{ path = \"...\" }} or {{ git = \"...\", tag = \"...\" }} source."
                ),
                Source::Builtin(kind) => bail!("Invalid source {kind:?} for dependency {name}"),
                Source::Local(location) => location.path.clone(),
                Source::Git(git) => {
                    let refresh = self
                        .refresh
                        .is_some_and(|which| which.is_none_or(|which| which == name));
                    let previous = self
                        .locked
                        .get(&name)
                        .filter(|entry| entry.git == git.git && entry.tag == git.tag);
                    let (location, revision) =
                        checkout(git, previous, refresh, self.policy.network)
                            .with_context(|| format!("Resolve dependency {name}"))?;
                    self.next_lock.insert(
                        name.clone(),
                        LockedGit {
                            git: git.git.clone(),
                            tag: git.tag.clone(),
                            revision,
                            dependencies: BTreeSet::new(),
                        },
                    );
                    location
                }
            }
            .canonicalize()?;
            if !location.join("package.json").is_file() {
                bail!("Dependency {name} is missing package.json entry metadata");
            }
            self.sources
                .insert(name.clone(), (source, location.clone(), owner.to_owned()));
            resolved.insert(name, location);
        }
        self.edges.insert(owner.to_owned(), resolved.clone());
        Ok(resolved)
    }

    pub(crate) fn finish(mut self) -> Result<BTreeMap<String, PathBuf>> {
        fn visit<'a>(
            path: &'a Path,
            edges: &'a BTreeMap<PathBuf, BTreeMap<String, PathBuf>>,
            stack: &mut Vec<(&'a str, &'a Path)>,
            done: &mut BTreeSet<&'a Path>,
        ) -> Result<()> {
            if let Some(children) = edges.get(path) {
                for (name, child) in children {
                    if let Some(start) = stack.iter().position(|(_, path)| *path == child) {
                        let chain = stack[start..]
                            .iter()
                            .map(|(name, _)| *name)
                            .chain([name.as_str()])
                            .collect::<Vec<_>>()
                            .join(" -> ");
                        bail!("Impasto dependency cycle: {chain}");
                    }
                    if done.insert(child) {
                        stack.push((name, child));
                        visit(child, edges, stack, done)?;
                        stack.pop();
                    }
                }
            }
            Ok(())
        }

        let mut done = BTreeSet::new();
        for path in self.edges.keys() {
            if done.insert(path.as_path()) {
                visit(path, &self.edges, &mut vec![("root", path)], &mut done)?;
            }
        }
        if let Some(Some(package)) = self.refresh
            && !self.next_lock.contains_key(package)
        {
            bail!("{package} is not a Git package in the current dependency graph");
        }
        for (name, locked) in &mut self.next_lock {
            if let Some((_, location, _)) = self.sources.get(name)
                && let Some(children) = self.edges.get(location)
            {
                locked.dependencies = children.keys().cloned().collect();
            }
        }
        let lock_path = self.root.join("impasto.lock");
        let roots: BTreeSet<String> = self
            .edges
            .get(self.root)
            .into_iter()
            .flat_map(BTreeMap::keys)
            .cloned()
            .collect();
        let graph: BTreeMap<String, BTreeSet<String>> = self
            .sources
            .iter()
            .map(|(name, (_, path, _))| {
                let edges = self
                    .edges
                    .get(path)
                    .into_iter()
                    .flat_map(BTreeMap::keys)
                    .cloned()
                    .collect();
                (name.clone(), edges)
            })
            .collect();
        let next_lock = Lock {
            version: 2,
            roots,
            graph,
            packages: self.next_lock,
        };
        let needs_lock = !self.sources.is_empty() || self.lock_exists;
        if needs_lock {
            match self.policy.lockfile {
                LockfilePolicy::Update => {
                    crate::plugins::write(&lock_path, &toml::to_string_pretty(&next_lock)?)?;
                }
                LockfilePolicy::Frozen => {
                    let root_label = if self.root.join("app.toml").is_file() {
                        "app.toml"
                    } else if self.root.join("plugin.toml").is_file() {
                        "plugin.toml"
                    } else {
                        "root"
                    };
                    if !self.lock_exists {
                        let chain = next_lock.roots.iter().next().map_or_else(
                            || root_label.to_owned(),
                            |first| format!("{root_label} -> {first}"),
                        );
                        bail!(
                            "impasto.lock is missing while running with --frozen ({chain}). \
                             Run `impasto packages get` without --frozen to generate it."
                        );
                    }
                    let Some(existing) = self.locked_lock.as_ref() else {
                        bail!(
                            "impasto.lock uses a legacy format that cannot satisfy --frozen for {root_label}. \
                             Run `impasto packages get` without --frozen to upgrade it to version 2."
                        );
                    };
                    if let Some(drift) = describe_lock_drift(
                        self.root,
                        root_label,
                        existing,
                        &next_lock,
                        &self.edges,
                    ) {
                        bail!("impasto.lock is out of date while running with --frozen: {drift}");
                    }
                }
            }
        }
        Ok(self
            .sources
            .into_iter()
            .map(|(name, (_, path, _))| (name, path))
            .collect())
    }
}

fn describe_lock_drift(
    root: &Path,
    root_label: &str,
    expected: &Lock,
    actual: &Lock,
    edges: &BTreeMap<PathBuf, BTreeMap<String, PathBuf>>,
) -> Option<String> {
    if let Some(added) = actual.roots.difference(&expected.roots).next() {
        return Some(format!(
            "unlocked root dependency `{added}` ({root_label} -> {added})"
        ));
    }
    if let Some(removed) = expected.roots.difference(&actual.roots).next() {
        return Some(format!(
            "locked root dependency `{removed}` is no longer declared ({root_label} -> {removed})"
        ));
    }

    for (owner, actual_deps) in &actual.graph {
        let Some(expected_deps) = expected.graph.get(owner) else {
            let chain = resolved_chain(root, root_label, edges, owner);
            return Some(format!(
                "dependency `{owner}` is missing from impasto.lock ({chain})"
            ));
        };
        if let Some(added) = actual_deps.difference(expected_deps).next() {
            let chain = resolved_chain(root, root_label, edges, owner);
            return Some(format!(
                "unlocked transitive dependency `{added}` ({chain} -> {added})"
            ));
        }
        if let Some(removed) = expected_deps.difference(actual_deps).next() {
            let chain = resolved_chain(root, root_label, edges, owner);
            return Some(format!(
                "locked transitive dependency `{removed}` was removed ({chain} -> {removed})"
            ));
        }
    }
    for owner in expected.graph.keys() {
        if !actual.graph.contains_key(owner) {
            let chain = locked_chain(root_label, expected, owner);
            return Some(format!(
                "locked dependency `{owner}` is no longer in the graph ({chain})"
            ));
        }
    }

    for (name, actual_pkg) in &actual.packages {
        let chain = resolved_chain(root, root_label, edges, name);
        let Some(expected_pkg) = expected.packages.get(name) else {
            return Some(format!("unlocked Git package `{name}` ({chain})"));
        };
        if expected_pkg != actual_pkg {
            return Some(format!("Git package `{name}` changed ({chain})"));
        }
    }
    for name in expected.packages.keys() {
        if !actual.packages.contains_key(name) {
            let chain = locked_chain(root_label, expected, name);
            return Some(format!(
                "locked Git package `{name}` is no longer present ({chain})"
            ));
        }
    }
    None
}

fn resolved_chain(
    root: &Path,
    root_label: &str,
    edges: &BTreeMap<PathBuf, BTreeMap<String, PathBuf>>,
    target: &str,
) -> String {
    use std::collections::VecDeque;

    let mut queue = VecDeque::from([(root.to_path_buf(), vec![root_label.to_owned()])]);
    let mut visited = BTreeSet::from([root.to_path_buf()]);
    while let Some((node, chain)) = queue.pop_front() {
        let Some(children) = edges.get(&node) else {
            continue;
        };
        for (name, child_path) in children {
            let mut next_chain = chain.clone();
            next_chain.push(name.clone());
            if name == target {
                return next_chain.join(" -> ");
            }
            if visited.insert(child_path.clone()) {
                queue.push_back((child_path.clone(), next_chain));
            }
        }
    }
    format!("{root_label} -> {target}")
}

fn locked_chain(root_label: &str, lock: &Lock, target: &str) -> String {
    use std::collections::VecDeque;

    let mut queue = VecDeque::new();
    let mut visited = BTreeSet::new();
    for root_dep in &lock.roots {
        let chain = vec![root_label.to_owned(), root_dep.clone()];
        if root_dep == target {
            return chain.join(" -> ");
        }
        if visited.insert(root_dep.clone()) {
            queue.push_back((root_dep.clone(), chain));
        }
    }
    while let Some((node, chain)) = queue.pop_front() {
        let Some(children) = lock.graph.get(&node) else {
            continue;
        };
        for child in children {
            let mut next_chain = chain.clone();
            next_chain.push(child.clone());
            if child == target {
                return next_chain.join(" -> ");
            }
            if visited.insert(child.clone()) {
                queue.push_back((child.clone(), next_chain));
            }
        }
    }
    format!("{root_label} -> {target}")
}

fn checkout(
    git: &Git,
    locked: Option<&LockedGit>,
    refresh: bool,
    network: NetworkPolicy,
) -> Result<(PathBuf, String)> {
    let url = url::Url::parse(&git.git).context("Git dependencies require an HTTPS URL")?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || git.tag.is_empty()
        || git.tag.starts_with('-')
    {
        bail!("Git dependencies require an HTTPS URL without credentials and a valid tag");
    }
    let home = std::env::var_os("IMPASTO_CACHE")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|home| PathBuf::from(home).join(".impasto"))
        })
        .context("Could not locate the Git package cache. Set IMPASTO_CACHE")?;
    let packages = home.join("packages");
    if network == NetworkPolicy::Online {
        fs::create_dir_all(&packages)?;
    }
    let key = URL_SAFE_NO_PAD.encode(Sha256::digest(format!("{}\0{}", git.git, git.tag)));
    let legacy = packages.join(&key);
    let by_revision = |revision: &str| packages.join(format!("{key}-{revision}"));
    if !refresh {
        let pinned = locked.map(|lock| by_revision(&lock.revision));
        for directory in pinned.iter().chain([&legacy]).filter(|path| path.is_dir()) {
            let (revision, tag) = git_revision(directory, &git.tag)?;
            if revision == tag && locked.is_none_or(|lock| revision == lock.revision) {
                return Ok((directory.clone(), revision));
            }
        }
    }
    if network == NetworkPolicy::Offline {
        bail!(
            "Git dependency {}@{} is not available in the local cache while running with --offline",
            git.git,
            git.tag
        );
    }
    let partial = tempfile::tempdir_in(&packages)?;
    let mut clone = Command::new("git");
    clone
        .args([
            "clone",
            "--quiet",
            "--depth=1",
            "--branch",
            &git.tag,
            "--",
            &git.git,
        ])
        .arg(partial.path());
    crate::project::toolchain::run(clone, "Fetch Git package")?;
    let (revision, tag) = git_revision(partial.path(), &git.tag)?;
    if revision != tag || (!refresh && locked.is_some_and(|lock| revision != lock.revision)) {
        bail!("Git tag {} does not match impasto.lock", git.tag);
    }
    let directory = by_revision(&revision);
    if let Err(error) = fs::rename(partial.path(), &directory) {
        let (existing, _) = git_revision(&directory, &git.tag).context(error)?;
        if existing != revision {
            bail!("Concurrent Git cache update resolved a different revision");
        }
    }
    Ok((directory, revision))
}

fn git_revision(root: &Path, tag: &str) -> Result<(String, String)> {
    let output = Command::new("git")
        .current_dir(root)
        .args(["rev-parse", "--verify", "HEAD"])
        .output()?;
    let tagged = Command::new("git")
        .current_dir(root)
        .args([
            "rev-parse",
            "--verify",
            &format!("refs/tags/{tag}^{{commit}}"),
        ])
        .output()?;
    if !output.status.success() || !tagged.status.success() {
        bail!("Read Git tag {tag}");
    }
    Ok((
        String::from_utf8(output.stdout)?.trim().to_owned(),
        String::from_utf8(tagged.stdout)?.trim().to_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_local_pkg(dir: &Path, name: &str, dep_entries: &str) -> Result<()> {
        fs::create_dir_all(dir)?;
        fs::write(
            dir.join("package.json"),
            serde_json::to_string(&serde_json::json!({ "name": name }))?,
        )?;
        fs::write(
            dir.join("plugin.toml"),
            format!("[dependencies]\n{dep_entries}"),
        )?;
        Ok(())
    }

    #[test]
    fn rejects_builtin_dependency_source_with_migration_guidance() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let app = dir.path().join("app");
        fs::create_dir_all(&app)?;
        fs::write(
            app.join("app.toml"),
            "[dependencies]\n\"@impasto/http\" = \"builtin\"\n",
        )?;
        let app_root = app.canonicalize()?;
        let policy = ResolutionPolicy {
            lockfile: LockfilePolicy::Update,
            network: NetworkPolicy::Offline,
        };
        let mut resolver = Resolver::new(&app_root, None, policy)?;
        let err = resolver
            .dependencies(&app_root)
            .expect_err("builtin source must be rejected");
        let msg = err.to_string();
        assert!(msg.contains("no longer supported"), "got: {msg}");
        assert!(msg.contains("@impasto/http"), "got: {msg}");
        assert!(msg.contains("path"), "got: {msg}");
        Ok(())
    }

    #[test]
    fn frozen_policy_never_writes_lock_and_reports_exact_drift_chain() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let app = dir.path().join("app");
        let pkg_a = dir.path().join("pkg-a");
        let pkg_b = dir.path().join("pkg-b");
        write_local_pkg(&pkg_a, "@foo/a", "")?;
        write_local_pkg(&pkg_b, "@bar/b", "")?;
        fs::create_dir_all(&app)?;
        fs::write(
            app.join("app.toml"),
            format!(
                "[dependencies]\n\"@foo/a\" = {{ path = {:?} }}\n",
                pkg_a.display()
            ),
        )?;

        let app_root = app.canonicalize()?;
        // Missing lockfile fails under --frozen without creating impasto.lock.
        let frozen = ResolutionPolicy {
            lockfile: LockfilePolicy::Frozen,
            network: NetworkPolicy::Offline,
        };
        let mut resolver = Resolver::new(&app_root, None, frozen)?;
        resolver.dependencies(&app_root)?;
        let err = resolver.finish().expect_err("missing lock must fail");
        let msg = err.to_string();
        assert!(msg.contains("--frozen"), "unexpected message: {msg}");
        assert!(
            msg.contains("app.toml -> @foo/a"),
            "unexpected message: {msg}"
        );
        assert!(!app_root.join("impasto.lock").exists());

        // Generate lockfile with Update policy.
        let update = ResolutionPolicy {
            lockfile: LockfilePolicy::Update,
            network: NetworkPolicy::Offline,
        };
        let mut resolver = Resolver::new(&app_root, None, update)?;
        let deps = resolver.dependencies(&app_root)?;
        for dep_path in deps.values() {
            resolver.dependencies(dep_path)?;
        }
        resolver.finish()?;
        let original_lock = fs::read_to_string(app_root.join("impasto.lock"))?;

        // Clean graph passes under --frozen without modifying impasto.lock.
        let mut resolver = Resolver::new(&app_root, None, frozen)?;
        let deps = resolver.dependencies(&app_root)?;
        for dep_path in deps.values() {
            resolver.dependencies(dep_path)?;
        }
        resolver.finish()?;
        assert_eq!(
            fs::read_to_string(app_root.join("impasto.lock"))?,
            original_lock
        );

        // Introduce transitive drift: @foo/a -> @bar/b.
        write_local_pkg(
            &pkg_a,
            "@foo/a",
            &format!("\"@bar/b\" = {{ path = {:?} }}\n", pkg_b.display()),
        )?;
        let mut resolver = Resolver::new(&app_root, None, frozen)?;
        let deps = resolver.dependencies(&app_root)?;
        for dep_path in deps.values() {
            let sub = resolver.dependencies(dep_path)?;
            for sub_path in sub.values() {
                resolver.dependencies(sub_path)?;
            }
        }
        let err = resolver
            .finish()
            .expect_err("drift must fail under --frozen");
        let msg = err.to_string();
        assert!(
            msg.contains("app.toml -> @foo/a -> @bar/b"),
            "expected full drift chain, got: {msg}"
        );
        assert_eq!(
            fs::read_to_string(app_root.join("impasto.lock"))?,
            original_lock,
            "frozen policy must never overwrite impasto.lock"
        );
        Ok(())
    }

    #[test]
    fn offline_policy_rejects_uncached_git_dependency_without_network() {
        let git = Git {
            git: "https://example.invalid/org/uncached-plugin.git".to_owned(),
            tag: "v1.2.3".to_owned(),
        };
        let err = checkout(&git, None, false, NetworkPolicy::Offline)
            .expect_err("uncached git dep must fail offline");
        let msg = err.to_string();
        assert!(msg.contains("--offline"), "unexpected message: {msg}");
        assert!(
            msg.contains("uncached-plugin.git"),
            "unexpected message: {msg}"
        );
    }
}

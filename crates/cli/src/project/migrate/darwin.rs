//! macOS / iOS Xcode project migration steps.

use std::collections::BTreeSet;

use anyhow::Result;

use super::diff::{build_unified_diff, read_optional};
use super::parse::matching_brace;
use super::{ConflictNote, FilePatch, MigrationPlan, ProjectMigrator};
use crate::plugins::graph::TargetPlatform;
use crate::project::app::App;
use crate::project::sdk::ResolvedSdk;

/// Migrates v0 Darwin `Runner.xcodeproj/project.pbxproj` (`Copy Impasto resources`)
/// to v1 `Impasto Assemble` + `Impasto Embed Resources` shell script phases.
pub struct DarwinXcodeBackendMigrator {
    target: TargetPlatform,
}

impl DarwinXcodeBackendMigrator {
    pub const fn new(target: TargetPlatform) -> Self {
        Self { target }
    }
}

impl ProjectMigrator for DarwinXcodeBackendMigrator {
    fn id(&self) -> &'static str {
        match self.target {
            TargetPlatform::Ios => "darwin-xcode-backend-ios",
            TargetPlatform::Macos => "darwin-xcode-backend-macos",
            TargetPlatform::Android | TargetPlatform::Ohos => "darwin-xcode-backend",
        }
    }

    fn platform(&self) -> Option<TargetPlatform> {
        Some(self.target)
    }

    fn plan(&self, app: &App, _sdk: &ResolvedSdk) -> Result<MigrationPlan> {
        let platform_name = self.target.as_str();
        let path = app
            .root
            .join(platform_name)
            .join("Runner.xcodeproj/project.pbxproj");
        let Some(before) = read_optional(&path)? else {
            return Ok(MigrationPlan::AlreadyUpToDate);
        };
        if before.contains("name = \"Impasto Assemble\"")
            && before.contains("name = \"Impasto Embed Resources\"")
        {
            return Ok(MigrationPlan::AlreadyUpToDate);
        }
        if !before.contains("name = \"Copy Impasto resources\"") {
            return Ok(MigrationPlan::AlreadyUpToDate);
        }

        let Some((embed_id, start, end)) = find_pbx_shell_phase(&before, "Copy Impasto resources")
        else {
            return Ok(MigrationPlan::Conflict {
                patches: Vec::new(),
                conflicts: vec![ConflictNote {
                    path,
                    location: "PBXShellScriptBuildPhase \"Copy Impasto resources\"".to_owned(),
                    reason: "Could not locate matching brace bounds for the legacy build phase."
                        .to_owned(),
                }],
            });
        };

        let assemble_id = allocate_pbx_id(&before);
        let assemble_script = format!(
            "set -eu\\nif [ -n \\\"${{IMPASTO_TOOLCHAIN_PATH:-}}\\\" ]; then\\n  export PATH=\\\"$IMPASTO_TOOLCHAIN_PATH:$PATH\\\"\\nfi\\nIMPASTO_BIN=\\\"${{IMPASTO_CLI:-$(command -v impasto || true)}}\\\"\\nif [ -z \\\"$IMPASTO_BIN\\\" ] || [ ! -x \\\"$IMPASTO_BIN\\\" ]; then\\n  echo \\\"error: Impasto CLI not found. Run impasto sync before building in Xcode.\\\" >&2\\n  exit 1\\nfi\\n\\\"$IMPASTO_BIN\\\" xcode-backend assemble {platform_name}\\n"
        );
        let embed_script = format!(
            "set -eu\\nif [ -n \\\"${{IMPASTO_TOOLCHAIN_PATH:-}}\\\" ]; then\\n  export PATH=\\\"$IMPASTO_TOOLCHAIN_PATH:$PATH\\\"\\nfi\\nIMPASTO_BIN=\\\"${{IMPASTO_CLI:-$(command -v impasto || true)}}\\\"\\nif [ -z \\\"$IMPASTO_BIN\\\" ] || [ ! -x \\\"$IMPASTO_BIN\\\" ]; then\\n  echo \\\"error: Impasto CLI not found. Run impasto sync before building in Xcode.\\\" >&2\\n  exit 1\\nfi\\n\\\"$IMPASTO_BIN\\\" xcode-backend embed {platform_name}\\n"
        );

        let replacement = format!(
            "        {assemble_id} = {{\n            isa = PBXShellScriptBuildPhase;\n            alwaysOutOfDate = 1;\n            buildActionMask = 2147483647;\n            files = ();\n            name = \"Impasto Assemble\";\n            runOnlyForDeploymentPostprocessing = 0;\n            shellPath = /bin/sh;\n            shellScript = \"{assemble_script}\";\n        }};\n        {embed_id} = {{\n            isa = PBXShellScriptBuildPhase;\n            alwaysOutOfDate = 1;\n            buildActionMask = 2147483647;\n            files = ();\n            name = \"Impasto Embed Resources\";\n            runOnlyForDeploymentPostprocessing = 0;\n            shellPath = /bin/sh;\n            shellScript = \"{embed_script}\";\n        }};"
        );

        let mut after = String::with_capacity(before.len() + replacement.len());
        after.push_str(&before[..start]);
        after.push_str(&replacement);
        after.push_str(&before[end..]);

        // Prepend the assemble phase to the target buildPhases list containing embed_id.
        if let Some(updated) = insert_build_phase_before(&after, &embed_id, &assemble_id) {
            after = updated;
        }

        let unified_diff = build_unified_diff(&app.root, &path, &before, &after);
        Ok(MigrationPlan::Patchable {
            patches: vec![FilePatch {
                path,
                before: Some(before),
                after,
                unified_diff,
            }],
        })
    }
}

fn find_pbx_shell_phase(pbx: &str, phase_name: &str) -> Option<(String, usize, usize)> {
    let needle = format!("name = \"{phase_name}\"");
    let name_pos = pbx.find(&needle)?;
    let open_brace = pbx[..name_pos].rfind('{')?;
    let close_brace = matching_brace(pbx, open_brace)?;
    let end = if pbx[close_brace + 1..].starts_with(';') {
        close_brace + 2
    } else {
        close_brace + 1
    };
    let line_start = pbx[..open_brace].rfind('\n').map_or(0, |idx| idx + 1);
    let id = pbx[line_start..open_brace]
        .trim()
        .trim_end_matches('=')
        .trim()
        .to_owned();
    Some((id, line_start, end))
}

fn allocate_pbx_id(pbx: &str) -> String {
    let mut used = BTreeSet::new();
    for token in pbx.split(|ch: char| !ch.is_ascii_hexdigit()) {
        if token.len() == 24 {
            used.insert(token.to_ascii_uppercase());
        }
    }
    for value in 0x19u32..0xFFFFu32 {
        let candidate = format!("A{value:023X}");
        if !used.contains(&candidate) {
            return candidate;
        }
    }
    "A00000000000000000000019".to_owned()
}

fn insert_build_phase_before(pbx: &str, embed_id: &str, assemble_id: &str) -> Option<String> {
    let mut search = 0;
    while let Some(rel) = pbx[search..].find("buildPhases = (") {
        let start = search + rel + "buildPhases = (".len();
        let rel_end = pbx[start..].find(");")?;
        let list = &pbx[start..start + rel_end];
        if list.contains(embed_id) && !list.contains(assemble_id) {
            let mut updated = String::with_capacity(pbx.len() + assemble_id.len() + 2);
            updated.push_str(&pbx[..start]);
            updated.push_str(assemble_id);
            updated.push_str(", ");
            updated.push_str(&pbx[start..]);
            return Some(updated);
        }
        search = start + rel_end;
    }
    None
}

//! Shipped tiered leader skills bundled alongside the base `wefton` setup skill.

use std::path::{Path, PathBuf};

use wefton_feature_ports::commands::guide::PAGES;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::filesystem::{EntryKind, FilesystemBoundary, FilesystemPort};

pub struct ShippedLeaderTier {
    pub name: &'static str,
    pub destination: &'static str,
    pub body: &'static str,
}

pub const SHIPPED_LEADER_TIERS: &[ShippedLeaderTier] = &[
    ShippedLeaderTier {
        name: "wefton-leader",
        destination: "wefton-leader/SKILL.md",
        body: include_str!("../../../../assets/skills/wefton-leader/SKILL.md"),
    },
    ShippedLeaderTier {
        name: "wefton-handover",
        destination: "wefton-handover/SKILL.md",
        body: include_str!("../../../../assets/skills/wefton-handover/SKILL.md"),
    },
    ShippedLeaderTier {
        name: "wefton-dispatch",
        destination: "wefton-dispatch/SKILL.md",
        body: include_str!("../../../../assets/skills/wefton-dispatch/SKILL.md"),
    },
];

pub(super) fn validated_tier_hashes(
    base_hash: &str,
    tiers: &[ShippedLeaderTier],
) -> Result<String, WeftonError> {
    if tiers.is_empty() {
        return Ok(base_hash.to_string());
    }
    let registry = wefton_skill_rules::format::embedded_field_registry()
        .map_err(|_| super::embedded::invalid_source())?;
    let mut combined = String::from(base_hash);
    for tier in tiers {
        if tier.body.is_empty() {
            return Err(super::embedded::invalid_source());
        }
        let tree = wefton_skill_rules::format::SkillTree {
            directory_name: tier.name.to_string(),
            skill_md: tier.body.as_bytes().to_vec(),
            resources: if tier.name == "wefton-leader" {
                PAGES
                    .iter()
                    .map(|page| wefton_skill_rules::format::SkillResource {
                        relative_path: format!("references/{}", page.file),
                        content: page.english.as_bytes().to_vec(),
                        executable: false,
                    })
                    .collect()
            } else {
                Vec::new()
            },
            source_revision: "embedded".to_string(),
        };
        let normalized = wefton_skill_rules::format::normalize(&tree, &registry)
            .map_err(|_| super::embedded::invalid_source())?;
        if normalized.frontmatter.name != tier.name {
            return Err(super::embedded::invalid_source());
        }
        combined.push('\n');
        combined.push_str(tier.name);
        combined.push(':');
        combined.push_str(&normalized.version_hash);
    }
    Ok(wefton_foundation::sha256_hex(combined.as_bytes()))
}

pub(super) fn expected_top_entries(tiers: &[ShippedLeaderTier]) -> Vec<PathBuf> {
    let mut expected = vec![PathBuf::from("SKILL.md")];
    for tier in tiers {
        expected.push(PathBuf::from(tier.name));
    }
    expected.sort();
    expected
}

pub(super) struct TierBundleContext<'a> {
    pub skill_abs: &'a Path,
    pub version_abs: &'a Path,
    pub state_abs: &'a Path,
    pub version_hash: &'a str,
    pub publishing: bool,
}

pub(super) fn ensure_tier_dirs(
    skill_boundary: &dyn FilesystemBoundary,
    version_boundary: &dyn FilesystemBoundary,
    ctx: &TierBundleContext<'_>,
    tiers: &[ShippedLeaderTier],
    fs: &dyn FilesystemPort,
) -> Result<(), WeftonError> {
    for tier in tiers {
        let tier_abs = ctx.skill_abs.join(tier.name);
        if super::embedded::link_target(skill_boundary, tier.name)?.is_some() {
            return Err(super::embedded::invalid_source());
        }
        match skill_boundary
            .stat(Path::new(tier.name))
            .map_err(super::embedded::validation_error)?
        {
            Some(identity) if identity.kind == EntryKind::Directory => {}
            Some(_) => return Err(super::embedded::invalid_source()),
            None => {
                super::embedded::ensure_level(fs, skill_boundary, ctx.skill_abs, tier.name)?;
            }
        }
        let tier_boundary = super::embedded::boundary_for(fs, &tier_abs)?;
        super::embedded::sweep_stage(
            tier_boundary.as_ref(),
            version_boundary,
            &tier_abs,
            ctx.state_abs,
            ctx.version_hash,
            fs,
        )?;
        let mut names = super::embedded::skill_names(tier_boundary.as_ref())?;
        names.sort();
        let leader = tier.name == "wefton-leader";
        if names.is_empty() && ctx.publishing {
            super::embedded::open_state(fs, version_boundary, ctx.version_abs, ctx.state_abs)?;
            super::embedded::publish(
                version_boundary,
                tier_boundary.as_ref(),
                &Path::new("wefton").join(tier.name),
                "SKILL.md",
                tier.body.as_bytes(),
            )?;
            names.push("SKILL.md".into());
        }
        if names != [PathBuf::from("SKILL.md")]
            && !(leader && names == [PathBuf::from("SKILL.md"), PathBuf::from("references")])
        {
            return Err(super::embedded::invalid_source());
        }
        if super::embedded::link_target(tier_boundary.as_ref(), "SKILL.md")?.is_some() {
            return Err(super::embedded::invalid_source());
        }
        match tier_boundary
            .stat(Path::new("SKILL.md"))
            .map_err(super::embedded::validation_error)?
        {
            Some(identity) if identity.kind == EntryKind::File => {}
            _ => return Err(super::embedded::invalid_source()),
        }
        match fs.entry_stat(&tier_abs.join("SKILL.md")) {
            Ok(stat) if stat.link_count == 1 => {}
            Ok(_) => return Err(super::embedded::invalid_source()),
            Err(error) if error.code == ErrorCode::NotFound => {
                return Err(super::embedded::invalid_source());
            }
            Err(error) => return Err(super::embedded::validation_error(error)),
        }
        let live = match tier_boundary.read_bounded(Path::new("SKILL.md"), 8 * 1024 * 1024) {
            Ok(bytes) => bytes,
            Err(error) if error.code == ErrorCode::NotFound => {
                return Err(super::embedded::invalid_source());
            }
            Err(error) => return Err(super::embedded::validation_error(error)),
        };
        if live != tier.body.as_bytes() {
            return Err(super::embedded::invalid_source());
        }
        if leader {
            ensure_pages(tier_boundary.as_ref(), version_boundary, &tier_abs, ctx, fs)?;
        }
    }
    Ok(())
}

/// Resume a partial publication only with the bundle's identity-bound marker.
/// A completed cache with a missing or altered page is damaged, never repaired in place.
fn ensure_pages(
    tier: &dyn FilesystemBoundary,
    version: &dyn FilesystemBoundary,
    tier_abs: &Path,
    ctx: &TierBundleContext<'_>,
    fs: &dyn FilesystemPort,
) -> Result<(), WeftonError> {
    use super::embedded::{
        boundary_for, ensure_level, invalid_source, publish, skill_names, validation_error,
    };
    let relative = Path::new("wefton/wefton-leader/references");
    let abs = tier_abs.join("references");
    if ctx.publishing {
        ensure_level(fs, tier, tier_abs, "references")?;
    } else if tier.stat(Path::new("references"))?.is_none() {
        return Err(invalid_source());
    }
    let pages = boundary_for(fs, &abs).map_err(validation_error)?;
    if version.stat(relative)? != Some(pages.identity()) {
        return Err(invalid_source());
    }
    let names = skill_names(pages.as_ref())?;
    if names
        .iter()
        .any(|name| !PAGES.iter().any(|page| name == Path::new(page.file)))
    {
        return Err(invalid_source());
    }
    for page in PAGES {
        let name = Path::new(page.file);
        let bytes = page.english.as_bytes();
        if !names.iter().any(|n| n == name) {
            if !ctx.publishing {
                return Err(invalid_source());
            }
            publish(version, pages.as_ref(), relative, page.file, bytes)?;
        }
        let identity = pages
            .stat(name)
            .map_err(validation_error)?
            .ok_or_else(invalid_source)?;
        if identity.kind != EntryKind::File {
            return Err(invalid_source());
        }
        let opened = pages
            .acquire_owned(name, &identity, "setup-skill-source")
            .map_err(validation_error)?;
        if opened.read_bounded(2500).map_err(validation_error)? != bytes {
            return Err(invalid_source());
        }
    }
    Ok(())
}

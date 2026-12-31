//! Which approved skills one turn gets, and why.
use std::collections::BTreeSet;
use std::path::Path;

use wefton_contracts::seat_skills::{GUEST_DIR, MAX, OTHER_GUEST_DIR, other_dir};
use wefton_foundation::core_error::WeftonError;
use wefton_skill_rules::router::{rank, tokenize};
use wefton_state_ports::store::StorePort;

use crate::approved::{Skill, SkillFolders, approved, read_approved, tell_changed};

const DESCRIPTION_CHARS: usize = 200;
const WHY_WORDS: usize = 4;
const FULL_LIST: usize = 40;
const OTHER_LINE_BYTES: usize = 4608;
// Forty listings including line breaks fit the default 8,000-character field.
const SEAT_LINE_BYTES: usize = 199;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chosen {
    pub skill: Skill,
    pub why: String,
}

impl Chosen {
    /// One line: name, what it is for, where it stands, why it is here.
    pub fn line(&self, place: &str) -> String {
        let about = description(&self.skill);
        format!("{} | {about} | {place} | {}", self.skill.id, self.why)
    }
}

fn description(skill: &Skill) -> String {
    skill
        .description
        .split(|c: char| c.is_whitespace() || c.is_control() || c == '|')
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(DESCRIPTION_CHARS)
        .collect()
}

fn seat_line(skill: &Skill, dir: &str, why: Option<&str>) -> String {
    let id = &skill.id;
    let path = format!("{dir}/{id}/SKILL.md");
    let room = SEAT_LINE_BYTES.saturating_sub(id.len() + path.len() + " |  | ".len());
    // Keep both the complete path and room for a purpose even for 64-byte names.
    let reason = why
        .filter(|why| why.len() + 3 + 24 <= room)
        .map(|why| format!(" | {why}"))
        .unwrap_or_default();
    let mut about = description(skill);
    about.truncate(about.floor_char_boundary(room - reason.len()));
    format!("{id} | {about} | {path}{reason}")
}

fn other_line(others: &[&Skill]) -> String {
    let mut line = format!(
        "Other approved skills (open {OTHER_GUEST_DIR}/NAME/SKILL.md by name, or list {OTHER_GUEST_DIR}/ for all)"
    );
    for (at, skill) in others.iter().enumerate() {
        // Reserve the count before adding a whole name. At most 256 approvals.
        if line.len() + 1 + skill.id.len() + " +256 more".len() > OTHER_LINE_BYTES {
            line.push_str(&format!(" +{} more", others.len() - at));
            break;
        }
        line.push(' ');
        line.push_str(&skill.id);
    }
    line
}

/// The skills whose name or description shares words with `query`, best first.
pub fn search(skills: &[Skill], query: &str) -> Vec<Chosen> {
    let docs: Vec<(&str, &str)> = skills
        .iter()
        .map(|skill| (skill.id.as_str(), skill.description.as_str()))
        .collect();
    let asked = tokenize(query);
    rank(&docs, query)
        .into_iter()
        .map(|at| {
            let skill = &skills[at];
            let has = tokenize(&format!("{} {}", skill.id, skill.description));
            let mut words: Vec<&str> = Vec::new();
            for word in &asked {
                if words.len() < WHY_WORDS && has.contains(word) && !words.contains(&word.as_str())
                {
                    words.push(word);
                }
            }
            Chosen {
                why: format!("shares words with the task: {}", words.join(", ")),
                skill: skill.clone(),
            }
        })
        .collect()
}

/// Resolve a saved choice without searching again, including an empty choice.
fn selection_candidates(skills: &[Skill], brief: &str, named: Option<&[String]>) -> Vec<Chosen> {
    match named {
        None => search(skills, brief),
        Some(ids) => {
            let matches = search(skills, brief);
            ids.iter()
                .filter_map(|id| skills.iter().find(|skill| &skill.id == id))
                .map(|skill| Chosen {
                    skill: skill.clone(),
                    why: matches
                        .iter()
                        .find(|chosen| chosen.skill.id == skill.id)
                        .map_or_else(
                            || "chosen by the dispatcher".into(),
                            |chosen| chosen.why.clone(),
                        ),
                })
                .collect()
        }
    }
}

/// Bring this turn's skills into `seat` and return their lines for the pack.
/// The dispatcher's names count when there are any; otherwise the search
/// picks up to `top`. What is not as approved is left out and reported.
#[allow(clippy::too_many_arguments)]
pub fn bring_in(
    store: &dyn StorePort,
    folders: &dyn SkillFolders,
    project: &str,
    role: &str,
    seat: &Path,
    brief: &str,
    named: &[String],
    top: usize,
    at_ms: u64,
) -> Result<Vec<String>, WeftonError> {
    bring_in_selected(
        store,
        folders,
        project,
        role,
        seat,
        brief,
        (!named.is_empty()).then_some(named),
        top,
        at_ms,
    )
}

/// Bring in an exact saved selection, or search when no selection has been made.
#[allow(clippy::too_many_arguments)]
pub fn bring_in_selected(
    store: &dyn StorePort,
    folders: &dyn SkillFolders,
    project: &str,
    role: &str,
    seat: &Path,
    brief: &str,
    named: Option<&[String]>,
    top: usize,
    at_ms: u64,
) -> Result<Vec<String>, WeftonError> {
    let selection = match named {
        Some(ids) => Selection::Saved { text: brief, ids },
        None => Selection::Brief {
            text: brief,
            named: &[],
            top,
        },
    };
    place_selection(store, folders, project, role, seat, selection, at_ms)
        .map(|placed| placed.lines)
}

pub enum Selection<'a> {
    Brief {
        text: &'a str,
        named: &'a [String],
        top: usize,
    },
    Saved {
        text: &'a str,
        ids: &'a [String],
    },
    Conversation(&'a [String]),
}

#[derive(Default)]
pub struct Placed {
    /// Only picks are saved with the conversation or scanned by the runtime.
    pub ids: Vec<String>,
    /// Picks first, then other accessible skills, then dispatcher metadata.
    pub lines: Vec<String>,
    pub compact: bool,
}

pub fn place_selection(
    store: &dyn StorePort,
    folders: &dyn SkillFolders,
    project: &str,
    role: &str,
    seat: &Path,
    selection: Selection<'_>,
    at_ms: u64,
) -> Result<Placed, WeftonError> {
    let catalog = approved(store)?;
    let skills: Vec<_> = catalog
        .iter()
        .filter(|skill| {
            cfg!(target_os = "linux") && skill.role.as_deref().is_none_or(|only| only == role)
        })
        .cloned()
        .collect();
    let (candidates, limit) = match selection {
        Selection::Brief {
            text,
            named: [],
            top,
        } => (search(&skills, text), top.min(MAX)),
        Selection::Brief { text, named, .. } | Selection::Saved { text, ids: named } => {
            (selection_candidates(&skills, text, Some(named)), MAX)
        }
        Selection::Conversation(ids) => (
            ids.iter()
                .filter_map(|id| skills.iter().find(|skill| &skill.id == id))
                .map(|skill| Chosen {
                    skill: skill.clone(),
                    why: "selected for this conversation".into(),
                })
                .collect(),
            MAX,
        ),
    };
    let verified = |skill: &Skill| match read_approved(folders, skill) {
        Ok(tree) => Some(tree),
        Err(found) => {
            if let Err(error) = tell_changed(store, project, skill, &found, at_ms) {
                wefton_foundation::eprintln_clean!("skill_changed_notice_failed: {error:?}");
            }
            None
        }
    };
    let mut placed = Placed::default();
    let mut checked = BTreeSet::new();
    let picks = candidates.into_iter().filter_map(|chosen| {
        if !checked.insert(chosen.skill.id.clone()) {
            return None;
        }
        let tree = verified(&chosen.skill)?;
        placed
            .lines
            .push(seat_line(&chosen.skill, GUEST_DIR, Some(&chosen.why)));
        placed.ids.push(chosen.skill.id);
        Some(tree)
    });
    folders.place(seat, &mut picks.take(limit))?;

    // Never read a failed pick again as a fallback. The ordered approvals
    // supply the same order for both the short list and its overflow count.
    let mut others = Vec::new();
    folders.place(
        &other_dir(seat),
        &mut skills
            .iter()
            .filter(|skill| !checked.contains(&skill.id))
            .filter_map(|skill| {
                let tree = verified(skill)?;
                others.push(skill);
                Some(tree)
            }),
    )?;
    placed.compact = placed.ids.len() + others.len() > FULL_LIST;
    if placed.compact {
        placed.lines.push(other_line(&others));
    } else {
        placed.lines.extend(
            others
                .into_iter()
                .map(|skill| seat_line(skill, OTHER_GUEST_DIR, None)),
        );
    }

    // Dispatchers may name skills for other roles, but never open those
    // folders. Check the entire approval before sharing even its metadata.
    if cfg!(target_os = "linux") && role == "dispatcher" {
        for skill in catalog {
            if let Some(only) = &skill.role
                && only != role
                && verified(&skill).is_some()
            {
                let why = format!("approved for {only}");
                placed
                    .lines
                    .push(Chosen { skill, why }.line("catalog only"));
            }
        }
    }
    Ok(placed)
}

#[cfg(test)]
mod kept_selection_tests {
    use super::*;

    #[test]
    fn skill_kept_empty_selection_does_not_search_again() {
        let skill = Skill {
            id: "other".into(),
            description: "rework".into(),
            folder: "/skill".into(),
            hash: "hash".into(),
            role: None,
            by: "leader".into(),
            at_ms: 0,
        };
        assert!(selection_candidates(&[skill], "rework", Some(&[])).is_empty());
    }

    #[test]
    fn skill_fallback_never_splits_names_and_counts_the_tail() {
        let skills: Vec<_> = (0..256)
            .map(|at| Skill {
                id: format!("s{at:063}"),
                description: "說明 | 內容\n".repeat(120),
                folder: "/skill".into(),
                hash: "hash".into(),
                role: None,
                by: "leader".into(),
                at_ms: 0,
            })
            .collect();
        let refs: Vec<_> = skills.iter().collect();
        let line = other_line(&refs);
        assert!(line.len() <= OTHER_LINE_BYTES);
        assert_eq!(line.lines().count(), 1);
        let (shown, count) = line.split_once(" +").unwrap();
        let names = shown
            .split_once(") ")
            .unwrap()
            .1
            .split_whitespace()
            .collect::<Vec<_>>();
        assert!(!names.is_empty());
        assert_eq!(
            names,
            skills[..names.len()]
                .iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>()
        );
        assert_eq!(count, format!("{} more", 256 - names.len()));
        let skill = &skills[0];
        let line = seat_line(skill, OTHER_GUEST_DIR, Some(&"why".repeat(100)));
        assert!(line.len() <= SEAT_LINE_BYTES);
        assert_eq!(line.lines().count(), 1);
        assert!(line.contains("說明 內容"));
        assert!(line.ends_with(&format!("{OTHER_GUEST_DIR}/{}/SKILL.md", skill.id)));
    }
}

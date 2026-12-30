//! Reconcile only the documents the market owns. The version is display text.
use super::{builtin, hash, Catalog, Origin, Package};
use crate::apps::{
    error::ApiError,
    skills::{self, SkillStore},
    store::AppStore,
};

pub(in crate::apps) fn update_official_skills(store: &AppStore, skills: &SkillStore) {
    if let Err(e) = builtin().and_then(|market| market.update_apps(store, skills)) {
        log::warn!("Cannot check official skills: {e}");
    }
}

impl Catalog {
    pub(super) fn update_apps(&self, store: &AppStore, skills: &SkillStore) -> Result<(), String> {
        for app in store.list()? {
            let Some(origin) = app.market else { continue };
            let Some(package) = self
                .apps
                .iter()
                .find(|p| p.source == origin.source && p.manifest.id == origin.id)
            else {
                continue;
            };
            if let Err(e) = package.update(store, skills, &app.id, &origin) {
                log::warn!("Cannot update official skills for {}: {e}", app.id);
            }
        }
        Ok(())
    }
}

#[derive(serde::Serialize)]
pub(in crate::apps) struct Change<'a> {
    pub name: String,
    installed: Option<String>,
    new: Option<&'a str>,
}

pub(in crate::apps) struct Plan<'a> {
    pub changes: Vec<Change<'a>>,
    next: Origin,
    count: usize,
}

impl Package {
    pub(in crate::apps) fn adopt(
        &self,
        store: &AppStore,
        skills: &SkillStore,
        id: &str,
    ) -> Result<(), ApiError> {
        let names = skills.names(id)?;
        let missing: Vec<_> = self.missing(&names).collect();
        skills::check_count(names.len() + missing.len())?;
        let origin = self.origin_for(missing.iter().copied());
        let documents = missing.iter().map(|s| (s.name.as_str(), s.raw.as_str()));
        skills.add_batch(id, documents, || store.set_market(id, &origin))
    }

    // Both the review screen and the write path compute this from the
    // current documents. Never trust a client-supplied list of changes.
    pub(in crate::apps) fn plan(
        &self,
        skills: &SkillStore,
        id: &str,
        origin: &Origin,
    ) -> Result<Plan<'_>, ApiError> {
        let mut next = origin.clone();
        let mut changes = Vec::new();
        // A new, unrecorded file could also be the user's own copy, even
        // when byte-identical. Recover only additions we started ourselves.
        for (name, expected) in std::mem::take(&mut next.pending) {
            if skills
                .document(id, &name)?
                .is_some_and(|raw| hash(&raw) == expected)
            {
                next.skills.insert(name, expected);
            }
        }

        // Retire first so a full application can still exchange skills.
        let retired: Vec<_> = next
            .skills
            .keys()
            .filter(|name| !self.skills.iter().any(|s| s.name == **name))
            .cloned()
            .collect();
        for name in retired {
            let old = next.skills.remove(&name).unwrap();
            if let Some(raw) = skills.document(id, &name)?.filter(|raw| hash(raw) == old) {
                changes.push(Change {
                    name,
                    installed: Some(raw),
                    new: None,
                });
            }
        }

        let names = skills.names(id)?;
        let mut count = names.len().saturating_sub(changes.len());
        for skill in &self.skills {
            let name = &skill.name;
            let Some(old) = next.skills.get_mut(name) else {
                if !names.contains(name) {
                    count += 1;
                    changes.push(Change {
                        name: name.clone(),
                        installed: None,
                        new: Some(&skill.raw),
                    });
                    next.pending.insert(name.clone(), hash(&skill.raw));
                }
                continue;
            };
            let Some(raw) = skills.document(id, name)? else {
                // Remember the deletion, including across later package versions.
                continue;
            };
            let mine = hash(&raw);
            let new = hash(&skill.raw);
            if mine == new {
                // Also repairs a crash after the atomic replacement.
                *old = new;
            } else if mine == *old {
                changes.push(Change {
                    name: name.clone(),
                    installed: Some(raw),
                    new: Some(&skill.raw),
                });
                *old = new;
            }
        }

        Ok(Plan {
            changes,
            next,
            count,
        })
    }

    pub(in crate::apps) fn update(
        &self,
        store: &AppStore,
        skills: &SkillStore,
        id: &str,
        origin: &Origin,
    ) -> Result<(), ApiError> {
        let Plan {
            changes,
            mut next,
            count,
        } = self.plan(skills, id, origin)?;
        if !next.pending.is_empty() {
            skills::check_count(count)?;
        }
        for change in &changes {
            match (change.installed.as_ref(), change.new) {
                (_, None) => skills.remove_document(id, &change.name, true)?,
                (Some(_), Some(raw)) => {
                    skills.save(id, &change.name, raw, false)?;
                }
                (None, Some(_)) => {} // Publish additions after recording pending hashes.
            }
        }
        if !next.pending.is_empty() {
            if next != *origin {
                store.set_market(id, &next)?;
            }
            for change in changes {
                if let (None, Some(raw)) = (change.installed, change.new) {
                    skills.add_document(id, &change.name, raw)?;
                }
            }
            next.skills.append(&mut next.pending);
        }
        next.version.clone_from(&self.manifest.version);
        if next != *origin {
            store.set_market(id, &next)?;
        }
        Ok(())
    }
}

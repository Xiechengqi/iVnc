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

    fn update(
        &self,
        store: &AppStore,
        skills: &SkillStore,
        id: &str,
        origin: &Origin,
    ) -> Result<(), ApiError> {
        let mut next = origin.clone();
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
            if skills
                .document(id, &name)?
                .is_some_and(|raw| hash(&raw) == old)
            {
                skills.remove_document(id, &name, true)?;
            }
        }

        let names = skills.names(id)?;
        let mut additions = Vec::new();
        for skill in &self.skills {
            let name = &skill.name;
            let Some(old) = next.skills.get_mut(name) else {
                if !names.contains(name) {
                    additions.push(skill);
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
                skills.save(id, name, &skill.raw, false)?;
                *old = new;
            }
        }

        if !additions.is_empty() {
            skills::check_count(names.len() + additions.len())?;
            if next != *origin {
                store.set_market(id, &next)?;
            }
            for skill in additions {
                skills.add_document(id, &skill.name, &skill.raw)?;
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

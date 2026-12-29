//! The site manager: saved connections.

use std::{path::PathBuf, sync::Mutex};

use bytestream_core::{Error, Result, remote::ConnectParams, store};
use serde::{Deserialize, Serialize};

/// A saved connection.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Site {
    /// Empty for sites that have not been saved yet.
    pub id: String,
    pub name: String,
    /// Optional group for sorting many sites.
    pub group: String,
    /// Connection data. The password is excluded from serialisation, see
    /// [`ConnectParams`]; it is stored by the `secrets` module.
    pub params: ConnectParams,
    /// Whether a password is stored in the credential store.
    pub save_password: bool,
    /// Folders to open after connecting; empty = default.
    pub local_folder: String,
    pub remote_folder: String,
    pub notes: String,
}

/// All sites together with the file they are saved in.
pub struct SiteStore {
    path: PathBuf,
    sites: Mutex<Vec<Site>>,
}

impl SiteStore {
    pub fn load(path: PathBuf) -> Self {
        Self { sites: Mutex::new(store::load_json(&path)), path }
    }

    /// All sites, sorted by group and name.
    pub fn list(&self) -> Vec<Site> {
        let mut sites = self.sites.lock().unwrap().clone();
        sites.sort_by_cached_key(|site| (site.group.to_lowercase(), site.name.to_lowercase()));
        sites
    }

    /// Adds a site or replaces the one with the same identifier.
    pub fn save(&self, site: Site) -> Result<()> {
        let mut sites = self.sites.lock().unwrap();
        match sites.iter_mut().find(|existing| existing.id == site.id) {
            Some(existing) => *existing = site,
            None => sites.push(site),
        }
        store::save_json(&self.path, &*sites)
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        let mut sites = self.sites.lock().unwrap();
        sites.retain(|site| site.id != id);
        store::save_json(&self.path, &*sites)
    }
}

impl Site {
    /// Checks the input and assigns an identifier to new sites.
    pub fn prepared(mut self) -> Result<Self> {
        self.name = self.name.trim().to_owned();
        self.group = self.group.trim().to_owned();
        if self.name.is_empty() {
            return Err(Error::invalid("name"));
        }
        self.params = self.params.normalized()?;
        if self.id.is_empty() {
            self.id = uuid::Uuid::new_v4().to_string();
        }
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_are_never_serialised() {
        let mut site = Site { name: "Test".into(), ..Default::default() };
        site.params.host = "example.org".into();
        site.params.username = "user".into();
        site.params.password = "top-secret".into();
        let site = site.prepared().unwrap();
        assert_eq!(site.params.port, 21);
        let path = std::env::temp_dir().join(format!("bytestream-{}.json", site.id));
        SiteStore::load(path.clone()).save(site).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(text.contains("example.org") && !text.contains("top-secret"));
    }
}

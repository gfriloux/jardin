//! Outils communs aux tests : un répertoire temporaire sans dépendance de plus.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// Répertoire unique, supprimé à la fin du test.
pub struct Temporaire(PathBuf);

impl Temporaire {
    pub fn nouveau(nom: &str) -> Self {
        static COMPTEUR: AtomicU32 = AtomicU32::new(0);
        let n = COMPTEUR.fetch_add(1, Ordering::Relaxed);
        let chemin =
            std::env::temp_dir().join(format!("jardin-test-{}-{n}-{nom}", std::process::id()));
        std::fs::create_dir_all(&chemin).expect("création du répertoire de test");
        Self(chemin)
    }

    pub fn chemin(&self) -> &Path {
        &self.0
    }
}

impl Drop for Temporaire {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

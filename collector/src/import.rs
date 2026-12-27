//! Archive → MariaDB. Rejouable, idempotent.
//!
//! La base n'est qu'un index dérivé : tout ce qu'elle contient peut être
//! reconstruit depuis l'archive. C'est ce qui rend le choix du moteur peu
//! risqué, et ce qui permet de tout recalculer après un changement de
//! calibration.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use mysql::prelude::*;
use mysql::{Conn, Opts, TxOpts};

use crate::frame::LigneArchive;

pub struct Options {
    pub data_dir: PathBuf,
    pub db_url: String,
    pub follow: bool,
    pub interval: u64,
    pub rejouer: bool,
}

pub fn executer(o: &Options) -> Result<()> {
    let mut conn = Conn::new(Opts::from_url(&o.db_url).context("URL de base invalide")?)
        .context("connexion à la base")?;
    eprintln!("import : {} -> base", o.data_dir.display());

    if o.rejouer {
        // On efface les repères, pas les données : l'unicité de
        // (source_file, source_line) fera le reste, chaque ligne déjà connue
        // sera simplement ignorée.
        conn.query_drop("DELETE FROM import_state")?;
        eprintln!("repères d'avancement effacés : relecture complète de l'archive");
    }

    loop {
        let conventions = charger_conventions(&mut conn)?;
        let mut total = 0usize;

        for fichier in fichiers_archive(&o.data_dir)? {
            let relatif = relatif(&o.data_dir, &fichier);
            total += importer_fichier(&mut conn, &fichier, &relatif, &conventions)
                .with_context(|| format!("import de {relatif}"))?;
        }

        if total > 0 {
            eprintln!("{total} trames importées");
        }
        if !o.follow {
            return Ok(());
        }
        std::thread::sleep(Duration::from_secs(o.interval));
    }
}

// ---------------------------------------------------------------------------
// Conventions de nommage des voies
// ---------------------------------------------------------------------------

/// Préfixes triés du plus long au plus court, pour que le plus spécifique
/// l'emporte : `soiltemp-` doit gagner contre `soil-`.
type Conventions = Vec<(String, String, String)>;

fn charger_conventions(conn: &mut Conn) -> Result<Conventions> {
    let mut c: Conventions = conn.query_map(
        "SELECT prefix, measurement_type, unit FROM channel_convention",
        |(p, t, u)| (p, t, u),
    )?;
    trier_conventions(&mut c);
    Ok(c)
}

/// `resoudre` prend la première correspondance : l'ordre est donc ce qui fait
/// gagner le préfixe le plus spécifique.
fn trier_conventions(c: &mut Conventions) {
    c.sort_by_key(|(p, _, _)| std::cmp::Reverse(p.len()));
}

fn resoudre<'a>(conventions: &'a Conventions, canal: &str) -> Option<(&'a str, &'a str)> {
    conventions
        .iter()
        .find(|(p, _, _)| canal.starts_with(p.as_str()))
        .map(|(_, t, u)| (t.as_str(), u.as_str()))
}

// ---------------------------------------------------------------------------
// Parcours de l'archive
// ---------------------------------------------------------------------------

fn fichiers_archive(racine: &Path) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    if !racine.exists() {
        return Ok(out);
    }
    for mois in std::fs::read_dir(racine)? {
        let mois = mois?.path();
        if !mois.is_dir() {
            continue;
        }
        for f in std::fs::read_dir(&mois)? {
            let f = f?.path();
            if f.extension().is_some_and(|e| e == "ndjson") {
                out.push(f);
            }
        }
    }
    out.sort();
    Ok(out)
}

fn relatif(racine: &Path, fichier: &Path) -> String {
    fichier
        .strip_prefix(racine)
        .unwrap_or(fichier)
        .to_string_lossy()
        .into_owned()
}

// ---------------------------------------------------------------------------
// Import d'un fichier
// ---------------------------------------------------------------------------

fn importer_fichier(
    conn: &mut Conn,
    fichier: &Path,
    relatif: &str,
    conventions: &Conventions,
) -> Result<usize> {
    let deja: Option<u32> = conn.exec_first(
        "SELECT last_line FROM import_state WHERE source_file = ?",
        (relatif,),
    )?;
    let deja = deja.unwrap_or(0) as usize;

    let contenu = std::fs::read_to_string(fichier)?;
    let lignes: Vec<&str> = contenu.lines().collect();
    if lignes.len() <= deja {
        return Ok(0);
    }

    let mut noeuds: HashMap<String, u32> = HashMap::new();
    let mut tx = conn.start_transaction(TxOpts::default())?;
    let mut importees = 0usize;
    let mut derniere = deja;

    for (i, ligne) in lignes.iter().enumerate().skip(deja) {
        let numero = i + 1;
        derniere = numero;

        if ligne.trim().is_empty() {
            continue;
        }

        let l: LigneArchive = match serde_json::from_str(ligne) {
            Ok(l) => l,
            Err(e) => {
                // Une ligne illisible ne doit pas bloquer le reste de
                // l'archive : on la signale et on avance. Elle reste dans le
                // fichier, donc récupérable si on veut y revenir.
                eprintln!("{relatif}:{numero} ignorée ({e})");
                continue;
            }
        };

        let node_id = match noeuds.get(&l.frame.node) {
            Some(id) => *id,
            None => {
                let id = id_du_noeud(&mut tx, &l.frame.node)?;
                noeuds.insert(l.frame.node.clone(), id);
                id
            }
        };

        let recu = l.received_at.format("%Y-%m-%d %H:%M:%S%.3f").to_string();

        tx.exec_drop(
            "INSERT INTO frame (node_id, seq, received_at, rssi_dbm, snr_db,
                                source_file, source_line)
             VALUES (?, ?, ?, ?, ?, ?, ?)
             ON DUPLICATE KEY UPDATE id = id",
            (node_id, l.frame.seq, &recu, l.rssi, l.snr, relatif, numero as u32),
        )?;

        let frame_id: Option<u64> = tx.exec_first(
            "SELECT id FROM frame WHERE source_file = ? AND source_line = ?",
            (relatif, numero as u32),
        )?;
        let Some(frame_id) = frame_id else { continue };

        let mut mesures: Vec<(u64, &str, &str, f64, &str)> = Vec::new();
        for (canal, valeur) in &l.frame.sensors {
            match resoudre(conventions, canal) {
                Some((t, u)) => mesures.push((frame_id, canal, t, *valeur, u)),
                None => eprintln!(
                    "{relatif}:{numero} voie inconnue « {canal} » — \
                     ajouter un préfixe dans channel_convention"
                ),
            }
        }
        // La batterie est une mesure comme une autre : le modèle est générique.
        if let Some(v) = l.frame.battery {
            if let Some((t, u)) = resoudre(conventions, "battery") {
                mesures.push((frame_id, "battery", t, v, u));
            }
        }

        tx.exec_batch(
            "INSERT INTO measurement (frame_id, channel, measurement_type, value, unit)
             VALUES (?, ?, ?, ?, ?)
             ON DUPLICATE KEY UPDATE value = VALUES(value)",
            mesures,
        )?;

        importees += 1;
    }

    tx.exec_drop(
        "INSERT INTO import_state (source_file, last_line) VALUES (?, ?)
         ON DUPLICATE KEY UPDATE last_line = VALUES(last_line)",
        (relatif, derniere as u32),
    )?;
    tx.commit()?;

    Ok(importees)
}

/// Rend l'identifiant du nœud, en le créant s'il est inconnu.
///
/// Créer plutôt que refuser : une trame ne doit jamais être perdue parce que
/// le matériel n'a pas encore été déclaré. Le nœud apparaît alors avec un
/// libellé explicite, et `v_current_wiring` montrera ses voies sans sonde
/// attachée — ce qui est le rappel qu'il reste à le déclarer.
fn id_du_noeud<C: Queryable>(conn: &mut C, uid: &str) -> Result<u32> {
    if let Some(id) = conn.exec_first("SELECT id FROM node WHERE uid = ?", (uid,))? {
        return Ok(id);
    }
    eprintln!("nœud « {uid} » inconnu : créé automatiquement, à déclarer");
    conn.exec_drop(
        "INSERT INTO node (uid, label) VALUES (?, ?)",
        (uid, format!("{uid} (non déclaré)")),
    )?;
    conn.exec_first("SELECT id FROM node WHERE uid = ?", (uid,))?
        .context("nœud introuvable après insertion")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::Temporaire;

    fn convention(prefixe: &str, type_mesure: &str, unite: &str) -> (String, String, String) {
        (prefixe.into(), type_mesure.into(), unite.into())
    }

    /// Les trois conventions du schéma, dans un ordre volontairement défavorable.
    fn conventions() -> Conventions {
        let mut c = vec![
            convention("soil-", "soil_moisture", "raw"),
            convention("battery", "voltage", "V"),
            convention("soiltemp-", "soil_temperature", "degC"),
        ];
        trier_conventions(&mut c);
        c
    }

    // --- resoudre -------------------------------------------------------

    #[test]
    fn resoudre_une_voie_par_son_prefixe() {
        assert_eq!(
            resoudre(&conventions(), "soil-01"),
            Some(("soil_moisture", "raw"))
        );
    }

    #[test]
    fn resoudre_le_nom_exact() {
        assert_eq!(resoudre(&conventions(), "battery"), Some(("voltage", "V")));
    }

    #[test]
    fn resoudre_le_prefixe_le_plus_long_l_emporte() {
        // Le piège est un préfixe nu `soil`, qui avalerait `soiltemp-` s'il
        // passait en premier.
        let mut c = vec![
            convention("soil", "soil_moisture", "raw"),
            convention("soiltemp-", "soil_temperature", "degC"),
        ];
        trier_conventions(&mut c);
        assert_eq!(
            resoudre(&c, "soiltemp-01"),
            Some(("soil_temperature", "degC"))
        );
        assert_eq!(resoudre(&c, "soil-01"), Some(("soil_moisture", "raw")));
    }

    #[test]
    fn resoudre_ne_depend_pas_de_l_ordre_d_arrivee_des_conventions() {
        let a = vec![
            convention("soil", "soil_moisture", "raw"),
            convention("soiltemp-", "soil_temperature", "degC"),
        ];
        let b = vec![a[1].clone(), a[0].clone()];
        for mut c in [a, b] {
            trier_conventions(&mut c);
            assert_eq!(
                resoudre(&c, "soiltemp-02"),
                Some(("soil_temperature", "degC"))
            );
        }
    }

    #[test]
    fn trier_conventions_range_du_plus_long_au_plus_court() {
        let mut c = vec![
            convention("a", "t", "u"),
            convention("abcd", "t", "u"),
            convention("abc", "t", "u"),
        ];
        trier_conventions(&mut c);
        let longueurs: Vec<usize> = c.iter().map(|(p, _, _)| p.len()).collect();
        assert_eq!(longueurs, [4, 3, 1]);
    }

    #[test]
    fn resoudre_une_voie_inconnue_rend_none() {
        // L'appelant s'en sert pour signaler « voie inconnue » et passer à la
        // suivante, sans perdre le reste de la trame.
        assert_eq!(resoudre(&conventions(), "humidity-01"), None);
        assert_eq!(resoudre(&conventions(), ""), None);
        assert_eq!(resoudre(&Vec::new(), "soil-01"), None);
    }

    #[test]
    fn resoudre_est_sensible_a_la_casse() {
        assert_eq!(resoudre(&conventions(), "SOIL-01"), None);
    }

    // --- relatif --------------------------------------------------------

    #[test]
    fn relatif_donne_la_cle_stable_de_import_state() {
        let r = relatif(
            Path::new("/data"),
            Path::new("/data/2026-08/NODE-001.ndjson"),
        );
        assert_eq!(r, "2026-08/NODE-001.ndjson");
    }

    #[test]
    fn relatif_ne_depend_pas_de_la_racine() {
        // Déplacer l'archive (hôte -> conteneur) ne doit pas faire croire à
        // l'importeur que tout est nouveau : la clé exclut la racine.
        let a = relatif(
            Path::new("stack/data"),
            Path::new("stack/data/2026-08/N1.ndjson"),
        );
        let b = relatif(Path::new("/data"), Path::new("/data/2026-08/N1.ndjson"));
        assert_eq!(a, b);
    }

    #[test]
    fn relatif_hors_de_la_racine_garde_le_chemin_entier() {
        let r = relatif(Path::new("/data"), Path::new("/ailleurs/N1.ndjson"));
        assert_eq!(r, "/ailleurs/N1.ndjson");
    }

    // --- fichiers_archive -----------------------------------------------

    #[test]
    fn fichiers_archive_sans_racine_rend_une_liste_vide() {
        let t = Temporaire::nouveau("absent");
        assert!(fichiers_archive(&t.chemin().join("nexiste-pas"))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn fichiers_archive_parcourt_les_mois_dans_l_ordre() {
        let t = Temporaire::nouveau("parcours");
        for f in [
            "2026-09/N1.ndjson",
            "2026-08/N2.ndjson",
            "2026-08/N1.ndjson",
            "2026-12/N1.ndjson",
        ] {
            let p = t.chemin().join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "").unwrap();
        }
        let trouves: Vec<String> = fichiers_archive(t.chemin())
            .unwrap()
            .iter()
            .map(|f| relatif(t.chemin(), f))
            .collect();
        assert_eq!(
            trouves,
            [
                "2026-08/N1.ndjson",
                "2026-08/N2.ndjson",
                "2026-09/N1.ndjson",
                "2026-12/N1.ndjson"
            ]
        );
    }

    #[test]
    fn fichiers_archive_ignore_ce_qui_n_est_pas_une_archive() {
        let t = Temporaire::nouveau("intrus");
        std::fs::create_dir_all(t.chemin().join("2026-08")).unwrap();
        std::fs::write(t.chemin().join("2026-08/N1.ndjson"), "").unwrap();
        std::fs::write(t.chemin().join("2026-08/notes.txt"), "").unwrap();
        std::fs::write(t.chemin().join("N9.ndjson"), "").unwrap(); // hors d'un dossier de mois

        let trouves = fichiers_archive(t.chemin()).unwrap();
        assert_eq!(trouves.len(), 1);
        assert!(trouves[0].ends_with("2026-08/N1.ndjson"));
    }
}

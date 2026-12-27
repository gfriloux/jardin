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
        let mut total = Bilan::default();

        for fichier in fichiers_archive(&o.data_dir)? {
            let relatif = relatif(&o.data_dir, &fichier);
            let bilan = importer_fichier(&mut conn, &fichier, &relatif, &conventions)
                .with_context(|| format!("import de {relatif}"))?;
            total.importees += bilan.importees;
            total.ignorees += bilan.ignorees;
        }

        if total.importees > 0 || total.ignorees > 0 {
            eprintln!(
                "{} trames importées, {} lignes illisibles ignorées",
                total.importees, total.ignorees
            );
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
// Lecture d'un fichier d'archive, sans base
// ---------------------------------------------------------------------------

/// Une ligne qu'on n'a pas su lire : où, et pourquoi.
#[derive(Debug, PartialEq)]
struct Ignoree {
    numero: usize,
    raison: String,
}

/// Ce qu'on tire d'un fichier d'archive à partir d'un repère.
struct Releve {
    /// Les lignes lisibles, avec leur numéro (à partir de 1).
    lues: Vec<(usize, LigneArchive)>,
    /// Les lignes illisibles, dans l'ordre.
    ignorees: Vec<Ignoree>,
    /// Le nouveau repère : le numéro de la dernière ligne examinée, lisible ou
    /// non. Jamais en deçà de `deja` : un fichier qui rétrécirait ne fait pas
    /// reculer l'avancement.
    derniere: usize,
}

/// Les lignes d'un fichier, sans leur terminateur (`\n` ou `\r\n`).
///
/// Sur des octets plutôt que sur un `&str` : une seule ligne non UTF-8 ne doit
/// pas rendre tout le fichier illisible.
fn decouper(contenu: &[u8]) -> Vec<&[u8]> {
    let mut lignes: Vec<&[u8]> = contenu.split(|&o| o == b'\n').collect();
    // Un fichier qui finit par `\n` laisse un morceau vide : ce n'est pas une ligne.
    if lignes.last().is_some_and(|l| l.is_empty()) {
        lignes.pop();
    }
    lignes
        .into_iter()
        .map(|l| l.strip_suffix(b"\r").unwrap_or(l))
        .collect()
}

/// Lit une ligne d'archive : la trame, `None` pour une ligne blanche, ou la
/// raison pour laquelle elle est illisible.
fn lire_ligne(brut: &[u8]) -> Result<Option<LigneArchive>, String> {
    let texte = std::str::from_utf8(brut)
        .map_err(|e| format!("UTF-8 invalide à l'octet {}", e.valid_up_to()))?;
    if texte.trim().is_empty() {
        return Ok(None);
    }
    serde_json::from_str(texte)
        .map(Some)
        .map_err(|e| e.to_string())
}

/// Lit ce qui suit les `deja` premières lignes. Ne touche ni à la base ni au
/// fichier : c'est ce qui fait qu'une ligne illisible ne peut ni bloquer les
/// suivantes ni être modifiée.
fn analyser(contenu: &[u8], deja: usize) -> Releve {
    let mut r = Releve {
        lues: Vec::new(),
        ignorees: Vec::new(),
        derniere: deja,
    };

    for (i, brut) in decouper(contenu).into_iter().enumerate().skip(deja) {
        let numero = i + 1;
        r.derniere = numero;
        match lire_ligne(brut) {
            Ok(Some(l)) => r.lues.push((numero, l)),
            Ok(None) => {}
            Err(raison) => r.ignorees.push(Ignoree { numero, raison }),
        }
    }
    r
}

/// Ce qu'un passage a fait d'un fichier.
#[derive(Default)]
struct Bilan {
    importees: usize,
    ignorees: usize,
}

// ---------------------------------------------------------------------------
// Import d'un fichier
// ---------------------------------------------------------------------------

fn importer_fichier(
    conn: &mut Conn,
    fichier: &Path,
    relatif: &str,
    conventions: &Conventions,
) -> Result<Bilan> {
    let deja: Option<u32> = conn.exec_first(
        "SELECT last_line FROM import_state WHERE source_file = ?",
        (relatif,),
    )?;
    let deja = deja.unwrap_or(0) as usize;

    let contenu = std::fs::read(fichier)?;
    let releve = analyser(&contenu, deja);
    if releve.derniere == deja {
        return Ok(Bilan::default());
    }

    // Une ligne illisible est signalée, comptée, et le repère passe au-delà :
    // elle ne bloque pas les suivantes. Elle reste dans le fichier, que
    // l'importeur n'ouvre qu'en lecture. Voir ADR-018.
    for ig in &releve.ignorees {
        eprintln!("{relatif}:{} ignorée ({})", ig.numero, ig.raison);
    }

    let mut noeuds: HashMap<String, u32> = HashMap::new();
    let mut tx = conn.start_transaction(TxOpts::default())?;
    let mut importees = 0usize;

    for (numero, l) in releve.lues {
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
            (
                node_id,
                l.frame.seq,
                &recu,
                l.rssi,
                l.snr,
                relatif,
                numero as u32,
            ),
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
        (relatif, releve.derniere as u32),
    )?;
    tx.commit()?;

    Ok(Bilan {
        importees,
        ignorees: releve.ignorees.len(),
    })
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

    // --- Lecture d'un fichier d'archive ---------------------------------

    const BONNE: &str = r#"{"received_at":"2026-08-20T12:00:00.123Z","rssi":-90,"snr":5.4,"frame":{"node":"N1","seq":1,"battery":4.8,"sensors":{"soil-01":1834}}}"#;

    fn numeros<T>(v: &[(usize, T)]) -> Vec<usize> {
        v.iter().map(|(n, _)| *n).collect()
    }

    #[test]
    fn une_ligne_illisible_ne_bloque_pas_les_suivantes() {
        let contenu = format!("{BONNE}\n{{pas du json\n{BONNE}\n{BONNE}\n");
        let r = analyser(contenu.as_bytes(), 0);

        assert_eq!(numeros(&r.lues), [1, 3, 4]);
        assert_eq!(r.ignorees.len(), 1);
        assert_eq!(r.ignorees[0].numero, 2);
        assert!(!r.ignorees[0].raison.is_empty());
        assert_eq!(r.derniere, 4);
    }

    #[test]
    fn le_repere_passe_au_dela_d_une_ligne_illisible_finale() {
        // Sinon le prochain passage la relirait, et la signalerait, à l'infini.
        let contenu = format!("{BONNE}\nillisible\n");
        let r = analyser(contenu.as_bytes(), 0);

        assert_eq!(numeros(&r.lues), [1]);
        assert_eq!(r.derniere, 2);

        let suite = analyser(contenu.as_bytes(), r.derniere);
        assert!(suite.lues.is_empty() && suite.ignorees.is_empty());
        assert_eq!(suite.derniere, 2);
    }

    #[test]
    fn une_ligne_illisible_deja_passee_n_est_plus_signalee() {
        let contenu = format!("illisible\n{BONNE}\nautre illisible\n");
        let r = analyser(contenu.as_bytes(), 2);

        assert_eq!(r.ignorees.len(), 1);
        assert_eq!(r.ignorees[0].numero, 3);
        assert_eq!(r.derniere, 3);
    }

    #[test]
    fn le_numero_signale_est_celui_du_fichier_pas_de_la_reprise() {
        let contenu = format!("{BONNE}\n{BONNE}\n{BONNE}\nillisible\n");
        let r = analyser(contenu.as_bytes(), 3);
        assert_eq!(r.ignorees[0].numero, 4);
    }

    #[test]
    fn une_ligne_non_utf8_n_empeche_pas_de_lire_le_reste_du_fichier() {
        let mut contenu = Vec::new();
        contenu.extend_from_slice(BONNE.as_bytes());
        contenu.extend_from_slice(b"\n\xff\xfe pas du texte\n");
        contenu.extend_from_slice(BONNE.as_bytes());
        contenu.push(b'\n');
        let r = analyser(&contenu, 0);

        assert_eq!(numeros(&r.lues), [1, 3]);
        assert_eq!(r.ignorees.len(), 1);
        assert_eq!(r.ignorees[0].numero, 2);
        assert!(
            r.ignorees[0].raison.contains("UTF-8"),
            "{}",
            r.ignorees[0].raison
        );
    }

    #[test]
    fn du_json_valide_mais_pas_une_trame_est_illisible() {
        let contenu = [
            r#"{"rssi":-90}"#,                                  // pas de frame
            r#"{"received_at":"hier","frame":{"node":"N1"}}"#, // date invalide
            r#"{"received_at":"2026-08-20T12:00:00Z","frame":{"node":"N1","sensors":{"soil-01":"sec"}}}"#,
            "[]",
            "null",
        ]
        .join("\n");
        let r = analyser(contenu.as_bytes(), 0);

        assert!(r.lues.is_empty());
        assert_eq!(r.ignorees.len(), 5);
        assert_eq!(r.derniere, 5);
    }

    #[test]
    fn le_bruit_de_demarrage_dans_l_archive_est_illisible_pas_fatal() {
        let contenu = format!("ets Jul 29 2019 12:21:46\n{BONNE}\n");
        let r = analyser(contenu.as_bytes(), 0);
        assert_eq!(numeros(&r.lues), [2]);
        assert_eq!(r.ignorees.len(), 1);
    }

    #[test]
    fn les_lignes_blanches_ne_sont_ni_lues_ni_signalees() {
        let contenu = format!("\n   \n{BONNE}\n\n");
        let r = analyser(contenu.as_bytes(), 0);

        assert_eq!(numeros(&r.lues), [3]);
        assert!(r.ignorees.is_empty());
        assert_eq!(r.derniere, 4);
    }

    #[test]
    fn les_fins_de_ligne_windows_et_l_absence_de_derniere_fin_de_ligne() {
        let contenu = format!("{BONNE}\r\n{BONNE}");
        let r = analyser(contenu.as_bytes(), 0);

        assert_eq!(numeros(&r.lues), [1, 2]);
        assert_eq!(r.derniere, 2);
    }

    #[test]
    fn un_fichier_plus_court_que_le_repere_ne_fait_pas_reculer_l_avancement() {
        let r = analyser(format!("{BONNE}\n").as_bytes(), 5);
        assert!(r.lues.is_empty() && r.ignorees.is_empty());
        assert_eq!(r.derniere, 5);
    }

    #[test]
    fn un_fichier_vide_n_avance_pas() {
        let r = analyser(b"", 0);
        assert_eq!(r.derniere, 0);
        assert!(r.lues.is_empty() && r.ignorees.is_empty());
    }

    #[test]
    fn l_importeur_relit_ce_que_le_collecteur_ecrit() {
        // Le contrat entre les deux binaires tient dans ce fichier texte : une
        // ligne produite par `vers_archive` doit passer par `analyser`.
        let recu = "2026-08-20T12:00:00.123Z".parse().unwrap();
        let brut = r#"{"rssi":-91,"snr":9.5,"frame":{"node":"NODE-001","seq":182,"battery":4.81,"sensors":{"soil-01":1834,"soil-02":1790}}}"#;
        let (_, ligne) = crate::frame::vers_archive(brut, recu).unwrap();
        let r = analyser(format!("{ligne}\n").as_bytes(), 0);

        assert!(r.ignorees.is_empty());
        let (_, l) = &r.lues[0];
        assert_eq!(l.frame.node, "NODE-001");
        assert_eq!(l.frame.sensors.len(), 2);
        assert_eq!(l.received_at, recu);
    }
}

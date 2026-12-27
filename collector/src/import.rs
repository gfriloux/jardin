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
use chrono::{DateTime, Months, NaiveDate, Utc};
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
        let maintenant = Utc::now();

        for fichier in fichiers_archive(&o.data_dir)? {
            let relatif = relatif(&o.data_dir, &fichier);
            let bilan = importer_fichier(&mut conn, &fichier, &relatif, &conventions, maintenant)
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

/// Délai de grâce après la fin d'un mois avant de tenir son fichier pour
/// complet : un collecteur qui a reçu une trame à 23 h 59 min 59 s peut encore
/// être en train de l'écrire quelques instants plus tard.
const GRACE_FIN_DE_MOIS: Duration = Duration::from_secs(3600);

/// Le fichier de ce mois est-il complet, c'est-à-dire que plus personne n'y
/// écrira ?
///
/// Le collecteur choisit le fichier d'après le mois **UTC** de réception
/// (`Archive::chemin`) : une fois ce mois passé, plus aucune trame ne lui est
/// destinée, et une dernière ligne sans `\n` n'est plus une trame en cours
/// d'écriture mais un reste d'arrêt brutal. Le mois se lit dans la clé du
/// fichier (`AAAA-MM/NODE.ndjson`) ; une clé qu'on ne sait pas lire n'est
/// jamais tenue pour complète, ce qui est le côté prudent.
fn fichier_complet(relatif: &str, maintenant: DateTime<Utc>) -> bool {
    let Some(mois) = relatif.split('/').next() else {
        return false;
    };
    let Ok(debut) = NaiveDate::parse_from_str(&format!("{mois}-01"), "%Y-%m-%d") else {
        return false;
    };
    let Some(fin) = debut
        .checked_add_months(Months::new(1))
        .and_then(|d| d.and_hms_opt(0, 0, 0))
    else {
        return false;
    };
    maintenant >= fin.and_utc() + GRACE_FIN_DE_MOIS
}

/// Les lignes d'un fichier, sans leur terminateur (`\n` ou `\r\n`).
///
/// Sur des octets plutôt que sur un `&str` : une seule ligne non UTF-8 ne doit
/// pas rendre tout le fichier illisible.
///
/// Une dernière ligne **sans `\n`** n'est rendue que si `complet` : sinon c'est
/// peut-être une trame que le collecteur est en train d'écrire, et l'examiner
/// la ferait passer pour illisible puis avancer le repère au-delà. Voir ADR-021.
fn decouper(contenu: &[u8], complet: bool) -> Vec<&[u8]> {
    let mut lignes: Vec<&[u8]> = contenu.split(|&o| o == b'\n').collect();
    // Un fichier qui finit par `\n` laisse un morceau vide : ce n'est pas une
    // ligne. Un morceau non vide en dernier, c'est une ligne sans terminateur.
    let sans_terminateur = lignes.last().is_some_and(|l| !l.is_empty());
    if lignes.last().is_some_and(|l| l.is_empty()) || (sans_terminateur && !complet) {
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
///
/// `complet` dit si le fichier peut encore grandir (voir [`fichier_complet`]) :
/// tant qu'il le peut, une dernière ligne sans `\n` est laissée pour un
/// prochain passage et le repère reste avant elle.
fn analyser(contenu: &[u8], deja: usize, complet: bool) -> Releve {
    let mut r = Releve {
        lues: Vec::new(),
        ignorees: Vec::new(),
        derniere: deja,
    };

    for (i, brut) in decouper(contenu, complet)
        .into_iter()
        .enumerate()
        .skip(deja)
    {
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
    maintenant: DateTime<Utc>,
) -> Result<Bilan> {
    let deja: Option<u32> = conn.exec_first(
        "SELECT last_line FROM import_state WHERE source_file = ?",
        (relatif,),
    )?;
    let deja = deja.unwrap_or(0) as usize;

    let contenu = std::fs::read(fichier)?;
    let releve = analyser(&contenu, deja, fichier_complet(relatif, maintenant));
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
        let r = analyser(contenu.as_bytes(), 0, true);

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
        let r = analyser(contenu.as_bytes(), 0, true);

        assert_eq!(numeros(&r.lues), [1]);
        assert_eq!(r.derniere, 2);

        let suite = analyser(contenu.as_bytes(), r.derniere, true);
        assert!(suite.lues.is_empty() && suite.ignorees.is_empty());
        assert_eq!(suite.derniere, 2);
    }

    #[test]
    fn une_ligne_illisible_deja_passee_n_est_plus_signalee() {
        let contenu = format!("illisible\n{BONNE}\nautre illisible\n");
        let r = analyser(contenu.as_bytes(), 2, true);

        assert_eq!(r.ignorees.len(), 1);
        assert_eq!(r.ignorees[0].numero, 3);
        assert_eq!(r.derniere, 3);
    }

    #[test]
    fn le_numero_signale_est_celui_du_fichier_pas_de_la_reprise() {
        let contenu = format!("{BONNE}\n{BONNE}\n{BONNE}\nillisible\n");
        let r = analyser(contenu.as_bytes(), 3, true);
        assert_eq!(r.ignorees[0].numero, 4);
    }

    #[test]
    fn une_ligne_non_utf8_n_empeche_pas_de_lire_le_reste_du_fichier() {
        let mut contenu = Vec::new();
        contenu.extend_from_slice(BONNE.as_bytes());
        contenu.extend_from_slice(b"\n\xff\xfe pas du texte\n");
        contenu.extend_from_slice(BONNE.as_bytes());
        contenu.push(b'\n');
        let r = analyser(&contenu, 0, true);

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
        let r = analyser(contenu.as_bytes(), 0, true);

        assert!(r.lues.is_empty());
        assert_eq!(r.ignorees.len(), 5);
        assert_eq!(r.derniere, 5);
    }

    #[test]
    fn le_bruit_de_demarrage_dans_l_archive_est_illisible_pas_fatal() {
        let contenu = format!("ets Jul 29 2019 12:21:46\n{BONNE}\n");
        let r = analyser(contenu.as_bytes(), 0, true);
        assert_eq!(numeros(&r.lues), [2]);
        assert_eq!(r.ignorees.len(), 1);
    }

    #[test]
    fn les_lignes_blanches_ne_sont_ni_lues_ni_signalees() {
        let contenu = format!("\n   \n{BONNE}\n\n");
        let r = analyser(contenu.as_bytes(), 0, true);

        assert_eq!(numeros(&r.lues), [3]);
        assert!(r.ignorees.is_empty());
        assert_eq!(r.derniere, 4);
    }

    #[test]
    fn les_fins_de_ligne_windows_et_l_absence_de_derniere_fin_de_ligne_dans_un_fichier_complet() {
        let contenu = format!("{BONNE}\r\n{BONNE}");
        let r = analyser(contenu.as_bytes(), 0, true);

        assert_eq!(numeros(&r.lues), [1, 2]);
        assert_eq!(r.derniere, 2);
    }

    // --- Dernière ligne sans terminateur --------------------------------

    #[test]
    fn une_derniere_ligne_sans_fin_de_ligne_attend_dans_un_fichier_qui_peut_grandir() {
        // Le collecteur est peut-être en train de l'écrire : l'examiner la
        // ferait passer pour illisible, et le repère passerait au-delà.
        let contenu = format!("{BONNE}\n{BONNE}\n{{\"received_at\":\"2026-08");
        let r = analyser(contenu.as_bytes(), 0, false);

        assert_eq!(numeros(&r.lues), [1, 2]);
        assert!(r.ignorees.is_empty(), "{:?}", r.ignorees);
        assert_eq!(
            r.derniere, 2,
            "le repère doit rester avant la ligne en cours"
        );
    }

    #[test]
    fn une_trame_entiere_mais_sans_fin_de_ligne_attend_aussi() {
        // Le JSON est complet, seul le `\n` manque : tant qu'il manque, on ne
        // sait pas que l'écriture est finie.
        let contenu = format!("{BONNE}\n{BONNE}");
        let r = analyser(contenu.as_bytes(), 0, false);

        assert_eq!(numeros(&r.lues), [1]);
        assert_eq!(r.derniere, 1);
    }

    #[test]
    fn la_ligne_en_attente_est_reprise_une_fois_terminee() {
        let en_cours = format!("{BONNE}\n{BONNE}");
        let premier = analyser(en_cours.as_bytes(), 0, false);
        assert_eq!(premier.derniere, 1);

        let termine = format!("{en_cours}\n");
        let second = analyser(termine.as_bytes(), premier.derniere, false);
        assert_eq!(numeros(&second.lues), [2]);
        assert_eq!(second.derniere, 2);
    }

    #[test]
    fn un_fragment_termine_par_le_collecteur_est_signale_et_la_trame_suivante_lue() {
        // Ce que donne un redémarrage : le collecteur ajoute `\n` au fragment,
        // puis écrit la trame suivante sur sa propre ligne.
        let fragment = r#"{"received_at":"2026-08-20T12:00:00.000Z","rssi":-9"#;
        let en_cours = format!("{BONNE}\n{fragment}");
        let premier = analyser(en_cours.as_bytes(), 0, false);
        assert_eq!(numeros(&premier.lues), [1]);
        assert_eq!(premier.derniere, 1);

        let apres = format!("{en_cours}\n{BONNE}\n");
        let second = analyser(apres.as_bytes(), premier.derniere, false);
        assert_eq!(numeros(&second.lues), [3]);
        assert_eq!(second.ignorees.len(), 1);
        assert_eq!(second.ignorees[0].numero, 2);
        assert_eq!(second.derniere, 3);
    }

    #[test]
    fn un_fichier_complet_examine_sa_derniere_ligne_sans_fin_de_ligne() {
        // Le mois est passé, l'auteur est mort : la ligne n'arrivera jamais à
        // son terme. Elle est signalée, et le repère passe au-delà.
        let contenu = format!("{BONNE}\n{{\"received_at\":\"2026-08");
        let r = analyser(contenu.as_bytes(), 0, true);

        assert_eq!(numeros(&r.lues), [1]);
        assert_eq!(r.ignorees.len(), 1);
        assert_eq!(r.ignorees[0].numero, 2);
        assert_eq!(r.derniere, 2);
    }

    #[test]
    fn un_fichier_qui_finit_par_une_fin_de_ligne_est_lu_en_entier_meme_s_il_peut_grandir() {
        let contenu = format!("{BONNE}\n{BONNE}\n");
        let r = analyser(contenu.as_bytes(), 0, false);
        assert_eq!(numeros(&r.lues), [1, 2]);
        assert_eq!(r.derniere, 2);
    }

    #[test]
    fn un_cr_seul_en_fin_de_fichier_n_est_pas_une_fin_de_ligne() {
        let contenu = format!("{BONNE}\n{BONNE}\r");
        let r = analyser(contenu.as_bytes(), 0, false);
        assert_eq!(numeros(&r.lues), [1]);
        assert_eq!(r.derniere, 1);
    }

    #[test]
    fn un_fichier_sans_aucune_fin_de_ligne_n_avance_pas_tant_qu_il_peut_grandir() {
        let r = analyser(BONNE.as_bytes(), 0, false);
        assert!(r.lues.is_empty() && r.ignorees.is_empty());
        assert_eq!(r.derniere, 0);
    }

    // --- fichier_complet -------------------------------------------------

    fn a(s: &str) -> DateTime<Utc> {
        s.parse().unwrap()
    }

    #[test]
    fn le_fichier_du_mois_courant_n_est_pas_complet() {
        assert!(!fichier_complet(
            "2026-08/N1.ndjson",
            a("2026-08-20T12:00:00Z")
        ));
        assert!(!fichier_complet(
            "2026-08/N1.ndjson",
            a("2026-08-31T23:59:59Z")
        ));
    }

    #[test]
    fn le_fichier_d_un_mois_passe_est_complet_apres_le_delai_de_grace() {
        // Pile à minuit UTC, un write commencé à 23 h 59 min 59 s peut ne pas
        // être fini : on attend une heure.
        assert!(!fichier_complet(
            "2026-08/N1.ndjson",
            a("2026-09-01T00:00:00Z")
        ));
        assert!(!fichier_complet(
            "2026-08/N1.ndjson",
            a("2026-09-01T00:59:59Z")
        ));
        assert!(fichier_complet(
            "2026-08/N1.ndjson",
            a("2026-09-01T01:00:00Z")
        ));
        assert!(fichier_complet(
            "2026-08/N1.ndjson",
            a("2027-03-01T00:00:00Z")
        ));
    }

    #[test]
    fn le_mois_se_juge_en_utc_comme_le_collecteur() {
        // 1er septembre 01 h 30 à Paris (été) = 31 août 23 h 30 UTC : le
        // collecteur écrit encore dans 2026-08.
        assert!(!fichier_complet(
            "2026-08/N1.ndjson",
            a("2026-08-31T23:30:00Z")
        ));
    }

    #[test]
    fn la_fin_d_annee_passe_a_l_annee_suivante() {
        assert!(!fichier_complet(
            "2026-12/N1.ndjson",
            a("2027-01-01T00:30:00Z")
        ));
        assert!(fichier_complet(
            "2026-12/N1.ndjson",
            a("2027-01-01T01:00:00Z")
        ));
    }

    #[test]
    fn une_cle_sans_mois_lisible_n_est_jamais_complete() {
        let tard = a("2030-01-01T00:00:00Z");
        for cle in [
            "N1.ndjson",
            "/ailleurs/N1.ndjson",
            "n-importe/N1.ndjson",
            "2026-13/N1.ndjson",
            "",
        ] {
            assert!(!fichier_complet(cle, tard), "{cle}");
        }
    }

    #[test]
    fn le_mois_du_collecteur_et_celui_de_l_importeur_sont_le_meme() {
        // Le contrat : la clé qu'`Archive::chemin` produit pour un instant est
        // incomplète à cet instant, et complète quand son mois est passé.
        let racine = PathBuf::from("data");
        let archive = crate::collect::Archive::new(racine.clone());
        let instant = a("2026-08-31T23:59:59Z");
        let chemin = archive.chemin("N1", instant);
        let cle = relatif(&racine, &chemin);

        assert!(!fichier_complet(&cle, instant));
        assert!(fichier_complet(&cle, a("2026-09-01T01:00:00Z")));
    }

    #[test]
    fn un_fichier_plus_court_que_le_repere_ne_fait_pas_reculer_l_avancement() {
        let r = analyser(format!("{BONNE}\n").as_bytes(), 5, true);
        assert!(r.lues.is_empty() && r.ignorees.is_empty());
        assert_eq!(r.derniere, 5);
    }

    #[test]
    fn un_fichier_vide_n_avance_pas() {
        let r = analyser(b"", 0, true);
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
        let r = analyser(format!("{ligne}\n").as_bytes(), 0, true);

        assert!(r.ignorees.is_empty());
        let (_, l) = &r.lues[0];
        assert_eq!(l.frame.node, "NODE-001");
        assert_eq!(l.frame.sensors.len(), 2);
        assert_eq!(l.received_at, recu);
    }
}

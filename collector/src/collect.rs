//! Série → archive. Ne connaît ni SQL ni MQTT : sait écrire des lignes.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};

use crate::frame;

/// Réouvre le port après une coupure. Une carte débranchée puis rebranchée ne
/// doit pas demander d'intervention.
const ATTENTE_RECONNEXION: Duration = Duration::from_secs(5);

pub fn executer(port: &Path, baud: u32, data_dir: &Path) -> Result<()> {
    eprintln!(
        "collecte : {} @ {baud} bauds -> {}",
        port.display(),
        data_dir.display()
    );

    let mut archive = Archive::new(data_dir.to_path_buf());

    loop {
        match lire_jusqua_coupure(port, baud, &mut archive) {
            Ok(()) => eprintln!("port fermé, réouverture dans {ATTENTE_RECONNEXION:?}"),
            Err(e) => eprintln!("erreur sur {} : {e:#}", port.display()),
        }
        std::thread::sleep(ATTENTE_RECONNEXION);
    }
}

fn lire_jusqua_coupure(port: &Path, baud: u32, archive: &mut Archive) -> Result<()> {
    let serie = serialport::new(port.to_string_lossy(), baud)
        .timeout(Duration::from_secs(3600))
        .open()
        .with_context(|| format!("ouverture de {}", port.display()))?;

    eprintln!("port ouvert");
    lire_flux(BufReader::new(serie), archive, Utc::now)
}

/// Lit un flux de lignes jusqu'à sa fin et écrit les trames dans l'archive.
///
/// Séparé de l'ouverture du port pour pouvoir être éprouvé sur un flux en
/// mémoire : la logique de cadrage, de bruit et d'archive ne dépend pas de la
/// liaison série.
fn lire_flux<R: BufRead>(
    mut lecteur: R,
    archive: &mut Archive,
    horloge: impl Fn() -> DateTime<Utc>,
) -> Result<()> {
    let mut ligne = Vec::new();

    loop {
        ligne.clear();
        // read_until plutôt que lines() : une trame tronquée ou un octet non
        // UTF-8 ne doit pas interrompre la collecte.
        let n = lecteur.read_until(b'\n', &mut ligne)?;
        if n == 0 {
            return Ok(()); // fin de flux : la carte a été débranchée
        }

        let brut = String::from_utf8_lossy(&ligne);
        let brut = brut.trim();
        if brut.is_empty() {
            continue;
        }

        let recu = horloge();
        match frame::vers_archive(brut, recu) {
            Ok((node, sortie)) => archive.ecrire(&node, &sortie, recu)?,
            Err(e) => {
                // Bruit de démarrage de la carte, trame tronquée : on le note
                // et on continue. Ce n'est pas une erreur de la collecte.
                eprintln!("ignorée ({e}) : {}", tronquer(brut, 100));
            }
        }
    }
}

fn tronquer(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

/// Les fichiers de l'archive, un par nœud et par mois, ouverts en ajout.
pub(crate) struct Archive {
    racine: PathBuf,
    ouverts: HashMap<PathBuf, File>,
}

impl Archive {
    pub(crate) fn new(racine: PathBuf) -> Self {
        Self {
            racine,
            ouverts: HashMap::new(),
        }
    }

    /// Fichier d'un nœud pour le mois de `instant` (UTC) : `AAAA-MM/NODE.ndjson`.
    pub(crate) fn chemin(&self, node: &str, instant: DateTime<Utc>) -> PathBuf {
        let mois = instant.format("%Y-%m").to_string();
        self.racine.join(mois).join(format!("{node}.ndjson"))
    }

    fn ecrire(&mut self, node: &str, ligne: &str, instant: DateTime<Utc>) -> Result<()> {
        let chemin = self.chemin(node, instant);

        if !self.ouverts.contains_key(&chemin) {
            if let Some(parent) = chemin.parent() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("création de {}", parent.display()))?;
            }
            let mut f = OpenOptions::new()
                .create(true)
                .append(true)
                // Lecture, pour regarder le dernier octet. Elle n'affecte pas
                // l'écriture : en mode ajout, elle va toujours en fin de fichier.
                .read(true)
                .open(&chemin)
                .with_context(|| format!("ouverture de {}", chemin.display()))?;
            if terminer_la_ligne(&mut f)
                .with_context(|| format!("lecture de la fin de {}", chemin.display()))?
            {
                eprintln!(
                    "archive : {} finissait au milieu d'une ligne (collecteur coupé ?), \
                     fin de ligne ajoutée",
                    chemin.display()
                );
            }
            eprintln!("archive : {}", chemin.display());
            self.ouverts.insert(chemin.clone(), f);
        }

        let f = self
            .ouverts
            .get_mut(&chemin)
            .expect("inséré juste au-dessus");
        // Un seul `write` pour la ligne et son `\n` : `writeln!` les écrirait en
        // deux fois, et une coupure entre les deux laisserait une trame entière
        // sans terminateur.
        f.write_all(format!("{ligne}\n").as_bytes())?;
        // Vidage à chaque ligne : une coupure de courant ne doit pas coûter les
        // mesures encore en tampon. Le débit est de quelques lignes par minute,
        // le coût est nul.
        f.flush()?;
        Ok(())
    }
}

/// Si le fichier ne finit pas par `\n`, en ajoute un. Rend `true` dans ce cas.
///
/// Un collecteur coupé au milieu d'une ligne (courant, `kill -9`) laisse un
/// fragment sans terminateur. Sans ce `\n`, la première trame écrite après la
/// relance se collerait au fragment : une seule ligne illisible, qui coûterait
/// deux trames dont une valide. Avec lui, le fragment reste seul sur sa ligne.
/// Le fragment lui-même n'est jamais touché : l'archive ne se réécrit pas.
fn terminer_la_ligne(f: &mut File) -> std::io::Result<bool> {
    if f.metadata()?.len() == 0 {
        return Ok(false);
    }
    f.seek(SeekFrom::End(-1))?;
    let mut dernier = [0u8; 1];
    f.read_exact(&mut dernier)?;
    if dernier[0] == b'\n' {
        return Ok(false);
    }
    f.write_all(b"\n")?;
    f.flush()?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::Temporaire;
    use std::io::Cursor;

    fn instant(s: &str) -> DateTime<Utc> {
        s.parse().unwrap()
    }

    fn trame(node: &str, seq: u32) -> String {
        format!(
            r#"{{"rssi":-90,"snr":5.4,"frame":{{"node":"{node}","seq":{seq},"sensors":{{"soil-01":1834}}}}}}"#
        )
    }

    /// Passe `entree` dans `lire_flux`, l'horloge fixée à `quand`.
    fn collecter(racine: &Path, entree: &[u8], quand: &str) {
        let mut archive = Archive::new(racine.to_path_buf());
        let t = instant(quand);
        lire_flux(Cursor::new(entree.to_vec()), &mut archive, move || t).unwrap();
    }

    fn lignes(fichier: &Path) -> Vec<String> {
        std::fs::read_to_string(fichier)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect()
    }

    // --- Cadrage des lignes --------------------------------------------

    #[test]
    fn une_ligne_par_trame_quel_que_soit_le_terminateur() {
        let t = Temporaire::nouveau("cadrage");
        let entree = format!(
            "{}\r\n{}\n{}",
            trame("N1", 1),
            trame("N1", 2),
            trame("N1", 3)
        );
        collecter(t.chemin(), entree.as_bytes(), "2026-08-20T12:00:00Z");

        let l = lignes(&t.chemin().join("2026-08/N1.ndjson"));
        assert_eq!(l.len(), 3);
        for (i, ligne) in l.iter().enumerate() {
            assert!(ligne.contains(&format!(r#""seq":{}"#, i + 1)), "{ligne}");
            assert!(!ligne.contains('\r'));
        }
    }

    #[test]
    fn les_lignes_vides_ne_laissent_rien_dans_l_archive() {
        let t = Temporaire::nouveau("vides");
        let entree = format!("\n\r\n   \n{}\n\n", trame("N1", 1));
        collecter(t.chemin(), entree.as_bytes(), "2026-08-20T12:00:00Z");

        assert_eq!(lignes(&t.chemin().join("2026-08/N1.ndjson")).len(), 1);
    }

    #[test]
    fn un_octet_non_utf8_ne_coupe_pas_la_collecte() {
        let t = Temporaire::nouveau("utf8");
        let mut entree = Vec::new();
        entree.extend_from_slice(trame("N1", 1).as_bytes());
        entree.extend_from_slice(b"\n\xff\xfe\x80 pas du texte\n");
        entree.extend_from_slice(trame("N1", 2).as_bytes());
        entree.push(b'\n');
        collecter(t.chemin(), &entree, "2026-08-20T12:00:00Z");

        let l = lignes(&t.chemin().join("2026-08/N1.ndjson"));
        assert_eq!(l.len(), 2);
        assert!(l[1].contains(r#""seq":2"#));
    }

    #[test]
    fn une_trame_tronquee_est_ignoree_et_la_suivante_passe() {
        let t = Temporaire::nouveau("tronquee");
        let entree = format!(
            "{{\"rssi\":-90,\"frame\":{{\"node\":\"N1\",\n{}\n",
            trame("N1", 7)
        );
        collecter(t.chemin(), entree.as_bytes(), "2026-08-20T12:00:00Z");

        let l = lignes(&t.chemin().join("2026-08/N1.ndjson"));
        assert_eq!(l.len(), 1);
        assert!(l[0].contains(r#""seq":7"#));
    }

    // --- Bruit de démarrage --------------------------------------------

    #[test]
    fn le_bruit_de_demarrage_n_entre_pas_dans_l_archive() {
        let t = Temporaire::nouveau("bruit");
        let entree = format!(
            "ets Jul 29 2019 12:21:46\nrst:0x1 (POWERON_RESET),boot:0x13\n{}\nwaiting for download\n{}\n",
            trame("N1", 1),
            trame("N1", 2)
        );
        collecter(t.chemin(), entree.as_bytes(), "2026-08-20T12:00:00Z");

        let l = lignes(&t.chemin().join("2026-08/N1.ndjson"));
        assert_eq!(l.len(), 2);
        assert!(l.iter().all(|x| x.starts_with(r#"{"received_at":"#)));
        assert!(l.iter().all(|x| !x.contains("ets Jul")));
    }

    #[test]
    fn un_flux_de_bruit_seul_ne_cree_aucun_fichier() {
        let t = Temporaire::nouveau("silence");
        collecter(
            t.chemin(),
            b"ets Jul 29 2019\nrst:0x1\n",
            "2026-08-20T12:00:00Z",
        );

        assert_eq!(std::fs::read_dir(t.chemin()).unwrap().count(), 0);
    }

    // --- Routage : un fichier par nœud et par mois ----------------------

    #[test]
    fn un_fichier_par_noeud_dans_le_dossier_du_mois() {
        let t = Temporaire::nouveau("routage");
        let entree = format!(
            "{}\n{}\n{}\n",
            trame("N1", 1),
            trame("N2", 1),
            trame("N1", 2)
        );
        collecter(t.chemin(), entree.as_bytes(), "2026-08-20T12:00:00Z");

        assert_eq!(lignes(&t.chemin().join("2026-08/N1.ndjson")).len(), 2);
        assert_eq!(lignes(&t.chemin().join("2026-08/N2.ndjson")).len(), 1);
    }

    #[test]
    fn le_mois_est_celui_de_la_reception_en_utc() {
        let a = Archive::new(PathBuf::from("data"));
        // 23 h 30 à Paris le 31 août, c'est 21 h 30 UTC : le fichier suit
        // l'UTC, jamais l'heure locale.
        let chemin = a.chemin("N1", instant("2026-08-31T21:30:00Z"));
        assert_eq!(chemin, PathBuf::from("data/2026-08/N1.ndjson"));
        let chemin = a.chemin("N1", instant("2026-09-01T00:00:00Z"));
        assert_eq!(chemin, PathBuf::from("data/2026-09/N1.ndjson"));
    }

    #[test]
    fn changement_de_mois_en_cours_de_collecte() {
        let t = Temporaire::nouveau("bascule");
        let mut archive = Archive::new(t.chemin().to_path_buf());

        // Même Archive, donc mêmes descripteurs ouverts : c'est ce qui se passe
        // quand le collecteur tourne à cheval sur minuit.
        archive
            .ecrire("N1", &trame("N1", 1), instant("2026-08-31T23:59:59Z"))
            .unwrap();
        archive
            .ecrire("N1", &trame("N1", 2), instant("2026-09-01T00:00:00Z"))
            .unwrap();
        archive
            .ecrire("N1", &trame("N1", 3), instant("2026-09-01T00:00:30Z"))
            .unwrap();

        let aout = lignes(&t.chemin().join("2026-08/N1.ndjson"));
        let septembre = lignes(&t.chemin().join("2026-09/N1.ndjson"));
        assert_eq!(aout.len(), 1);
        assert!(aout[0].contains(r#""seq":1"#));
        assert_eq!(septembre.len(), 2);
        assert!(septembre[0].contains(r#""seq":2"#));
    }

    #[test]
    fn la_bascule_se_fait_aussi_par_le_flux() {
        let t = Temporaire::nouveau("bascule-flux");
        let mut archive = Archive::new(t.chemin().to_path_buf());
        let horloge = {
            let instants = std::cell::RefCell::new(vec![
                instant("2026-12-31T23:59:59Z"),
                instant("2027-01-01T00:00:01Z"),
            ]);
            move || instants.borrow_mut().remove(0)
        };
        let entree = format!("{}\n{}\n", trame("N1", 1), trame("N1", 2));
        lire_flux(Cursor::new(entree.into_bytes()), &mut archive, horloge).unwrap();

        assert_eq!(lignes(&t.chemin().join("2026-12/N1.ndjson")).len(), 1);
        assert_eq!(lignes(&t.chemin().join("2027-01/N1.ndjson")).len(), 1);
    }

    // --- Collecteur relancé -------------------------------------------

    #[test]
    fn un_redemarrage_complete_le_fichier_sans_le_tronquer_ni_le_dupliquer() {
        let t = Temporaire::nouveau("relance");
        let fichier = t.chemin().join("2026-08/N1.ndjson");

        collecter(
            t.chemin(),
            format!("{}\n{}\n", trame("N1", 1), trame("N1", 2)).as_bytes(),
            "2026-08-20T12:00:00Z",
        );
        let avant = std::fs::read_to_string(&fichier).unwrap();

        // Nouvelle Archive : le processus a été relancé, plus aucun descripteur
        // ouvert, mais le fichier existe déjà.
        collecter(
            t.chemin(),
            format!("{}\n", trame("N1", 3)).as_bytes(),
            "2026-08-20T12:05:00Z",
        );

        let apres = std::fs::read_to_string(&fichier).unwrap();
        assert!(apres.starts_with(&avant), "le début du fichier a changé");
        let l = lignes(&fichier);
        assert_eq!(l.len(), 3);
        assert!(l[2].contains(r#""seq":3"#));
        assert!(l[2].contains("2026-08-20T12:05:00.000Z"));
    }

    #[test]
    fn un_redemarrage_reprend_un_fichier_ecrit_par_une_autre_main() {
        let t = Temporaire::nouveau("existant");
        let dossier = t.chemin().join("2026-08");
        std::fs::create_dir_all(&dossier).unwrap();
        std::fs::write(dossier.join("N1.ndjson"), "ligne-deja-la\n").unwrap();

        collecter(
            t.chemin(),
            format!("{}\n", trame("N1", 1)).as_bytes(),
            "2026-08-20T12:00:00Z",
        );

        let l = lignes(&dossier.join("N1.ndjson"));
        assert_eq!(l.len(), 2);
        assert_eq!(l[0], "ligne-deja-la");
    }

    // --- Écriture coupée par un arrêt brutal -----------------------------

    #[test]
    fn un_fragment_sans_fin_de_ligne_ne_se_colle_pas_a_la_trame_suivante() {
        let t = Temporaire::nouveau("fragment");
        let dossier = t.chemin().join("2026-08");
        std::fs::create_dir_all(&dossier).unwrap();
        let fragment = r#"{"received_at":"2026-08-20T11:59:59.000Z","rssi":-9"#;
        std::fs::write(
            dossier.join("N1.ndjson"),
            format!("{}\n{fragment}", trame("N1", 1)),
        )
        .unwrap();

        collecter(
            t.chemin(),
            format!("{}\n", trame("N1", 2)).as_bytes(),
            "2026-08-20T12:00:00Z",
        );

        let l = lignes(&dossier.join("N1.ndjson"));
        assert_eq!(l.len(), 3, "{l:?}");
        assert_eq!(
            l[1], fragment,
            "le fragment reste tel quel, seul sur sa ligne"
        );
        assert!(l[2].contains(r#""seq":2"#));
        assert!(serde_json::from_str::<serde_json::Value>(&l[2]).is_ok());
    }

    #[test]
    fn un_fichier_qui_finit_par_une_fin_de_ligne_n_en_recoit_pas_de_plus() {
        let t = Temporaire::nouveau("propre");
        collecter(
            t.chemin(),
            format!("{}\n", trame("N1", 1)).as_bytes(),
            "2026-08-20T12:00:00Z",
        );
        collecter(
            t.chemin(),
            format!("{}\n", trame("N1", 2)).as_bytes(),
            "2026-08-20T12:05:00Z",
        );

        let contenu = std::fs::read_to_string(t.chemin().join("2026-08/N1.ndjson")).unwrap();
        assert!(
            !contenu.contains("\n\n"),
            "ligne vide ajoutée : {contenu:?}"
        );
        assert_eq!(contenu.lines().count(), 2);
    }

    #[test]
    fn un_fichier_vide_ne_recoit_pas_de_fin_de_ligne() {
        let t = Temporaire::nouveau("vide");
        let dossier = t.chemin().join("2026-08");
        std::fs::create_dir_all(&dossier).unwrap();
        std::fs::write(dossier.join("N1.ndjson"), "").unwrap();

        collecter(
            t.chemin(),
            format!("{}\n", trame("N1", 1)).as_bytes(),
            "2026-08-20T12:00:00Z",
        );

        assert_eq!(lignes(&dossier.join("N1.ndjson")).len(), 1);
    }

    #[test]
    fn la_fin_de_ligne_n_est_ajoutee_qu_a_l_ouverture_du_fichier() {
        // Le même processus écrit des lignes entières : il n'a pas à relire la
        // fin du fichier à chaque trame.
        let t = Temporaire::nouveau("une-fois");
        let mut archive = Archive::new(t.chemin().to_path_buf());
        let quand = instant("2026-08-20T12:00:00Z");
        for seq in 1..=3 {
            archive.ecrire("N1", &trame("N1", seq), quand).unwrap();
        }
        assert_eq!(lignes(&t.chemin().join("2026-08/N1.ndjson")).len(), 3);
    }

    // --- tronquer -------------------------------------------------------

    #[test]
    fn tronquer_laisse_une_chaine_courte_intacte() {
        assert_eq!(tronquer("abc", 3), "abc");
        assert_eq!(tronquer("", 3), "");
    }

    #[test]
    fn tronquer_coupe_et_marque_la_coupure() {
        assert_eq!(tronquer("abcdef", 3), "abc…");
    }

    #[test]
    fn tronquer_compte_des_caracteres_pas_des_octets() {
        // « é » pèse deux octets : couper à l'octet 3 tomberait au milieu.
        assert_eq!(tronquer("éééé", 3), "ééé…");
        assert_eq!(tronquer("éé", 2), "éé");
    }
}

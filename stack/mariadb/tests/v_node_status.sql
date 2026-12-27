-- =====================================================================
--  Jardin — épreuve de v_node_status (ADR-022)
--
--  À jouer sur une base où stack/mariadb/schema/*.sql vient d'être
--  chargé :
--
--      mariadb … jardin < stack/mariadb/tests/v_node_status.sql
--
--  Le fichier pose des nœuds d'essai, compare l'état rendu par la vue à
--  l'état attendu, puis ANNULE tout (ROLLBACK) : il ne laisse rien dans
--  la base. Un écart sort en erreur, avec la liste des nœuds en cause.
--
--  « Maintenant » est figé par SET TIMESTAMP : la vue compare à
--  UTC_TIMESTAMP(), et une épreuve qui dépend de l'heure à laquelle on la
--  lance ne prouve rien. Tous les instants sont donc relatifs à @t0.
-- =====================================================================

SET NAMES utf8mb4;
SET time_zone = '+00:00';
SET @t0 = TIMESTAMP '2026-12-01 12:00:00';
SET TIMESTAMP = UNIX_TIMESTAMP(@t0);

START TRANSACTION;

CREATE TEMPORARY TABLE attendu (
  uid   VARCHAR(32) NOT NULL PRIMARY KEY,
  state VARCHAR(16) NULL,          -- NULL : le nœud ne doit pas être listé
  typical_interval_s DOUBLE NULL,  -- NULL : pas vérifié
  pourquoi VARCHAR(160) NOT NULL
);

INSERT INTO attendu VALUES
  ('T-SAIN',      'ok',      60,   '30 trames à 60 s, la dernière il y a 30 s'),
  ('T-MUET',      'muet',    60,   '30 trames à 60 s, la dernière il y a 400 s'),
  ('T-LIMITE',    'ok',      60,   'âge de 300 s, pile au seuil : il faut le dépasser'),
  ('T-PERTES',    'ok',      60,   'une trame sur trois perdue, trois manquées à la fin (230 s)'),
  ('T-REBOOT',    'ok',      60,   'seq repart à 0 toutes les 7 trames'),
  ('T-REVENU',    'ok',      60,   'un jour de silence, puis 3 trames : le trou ne fausse pas l''intervalle'),
  ('T-LENT',      'ok',      900,  'période de 15 min, dernière trame il y a 40 min'),
  ('T-LENT-MUET', 'muet',    900,  'période de 15 min, dernière trame il y a 80 min'),
  ('T-DEUX',      'inconnu', NULL, 'deux trames'),
  ('T-QUATRE',    'inconnu', NULL, 'quatre trames : une de moins que min_frames'),
  ('T-CINQ',      'ok',      60,   'cinq trames : juste assez pour juger'),
  ('T-JAMAIS',    'inconnu', NULL, 'déclaré, jamais entendu'),
  ('T-RETIRE',    NULL,      NULL, 'retiré du service : son silence est voulu');

INSERT INTO node (uid, label, decommissioned_on)
SELECT uid, CONCAT('Épreuve — ', pourquoi),
       IF(uid = 'T-RETIRE', DATE '2026-11-01', NULL)
  FROM attendu;

-- Un nœud d'essai : `trames` créneaux espacés de `periode` secondes, le
-- dernier `age` secondes avant @t0. `seq_1_to_400` vient du moteur
-- Sequence de MariaDB ; k = 1 est le créneau le plus récent.
CREATE TEMPORARY TABLE plan (
  uid VARCHAR(32) NOT NULL PRIMARY KEY,
  trames INT NOT NULL, periode INT NOT NULL, age INT NOT NULL
);
INSERT INTO plan VALUES
  ('T-SAIN',      30,  60,   30),
  ('T-MUET',      30,  60,  400),
  ('T-LIMITE',    30,  60,  300),
  ('T-PERTES',    60,  60,   50),  -- les créneaux 1, 2 et un sur trois sont retirés plus bas
  ('T-REBOOT',    30,  60,   30),
  ('T-REVENU',    30,  60, 86400), -- l'ancienne série ; les 3 trames récentes plus bas
  ('T-LENT',      30, 900, 2400),
  ('T-LENT-MUET', 30, 900, 4800),
  ('T-DEUX',       2,  60,   30),
  ('T-QUATRE',     4,  60,   30),
  ('T-CINQ',       5,  60,   30),
  ('T-RETIRE',    30,  60, 86400);

INSERT INTO frame (node_id, seq, received_at, source_file, source_line)
SELECT n.id,
       IF(p.uid = 'T-REBOOT', (p.trames - s.seq) MOD 7, p.trames - s.seq),
       @t0 - INTERVAL (p.age + (s.seq - 1) * p.periode) SECOND,
       CONCAT('epreuve/', p.uid), s.seq
  FROM plan p
  JOIN node n ON n.uid = p.uid
  JOIN seq_1_to_400 s ON s.seq <= p.trames
 WHERE NOT (p.uid = 'T-PERTES' AND (s.seq <= 2 OR s.seq MOD 3 = 0));

INSERT INTO frame (node_id, seq, received_at, source_file, source_line)
SELECT n.id, 3 - s.seq, @t0 - INTERVAL (20 + (s.seq - 1) * 60) SECOND,
       'epreuve/T-REVENU-retour', s.seq
  FROM node n JOIN seq_1_to_3 s
 WHERE n.uid = 'T-REVENU';

-- Ce que la vue rend, à lire à l'œil.
SELECT v.node_uid, v.last_frame_at, v.age_s, v.frames_considered,
       v.typical_interval_s, v.silence_threshold_s, v.state, a.pourquoi
  FROM v_node_status v
  JOIN attendu a ON a.uid = v.node_uid
 ORDER BY v.node_uid;

-- Le verdict.
SET @ecarts = (
  SELECT GROUP_CONCAT(CONCAT(a.uid, ' : attendu ', COALESCE(a.state, 'absent'),
                             COALESCE(CONCAT(' à ', a.typical_interval_s, ' s'), ''),
                             ', obtenu ', COALESCE(v.state, 'absent'),
                             COALESCE(CONCAT(' à ', v.typical_interval_s, ' s'), ''))
                      ORDER BY a.uid SEPARATOR ' ; ')
    FROM attendu a
    LEFT JOIN v_node_status v ON v.node_uid = a.uid
   WHERE NOT (v.state <=> a.state)
      OR (a.typical_interval_s IS NOT NULL
          AND NOT (v.typical_interval_s <=> a.typical_interval_s))
);

ROLLBACK;
DROP TEMPORARY TABLE attendu, plan;
SET TIMESTAMP = DEFAULT;

DELIMITER //
BEGIN NOT ATOMIC
  IF @ecarts IS NOT NULL THEN
    SET @message = LEFT(CONCAT('v_node_status : ', @ecarts), 128);
    SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = @message;
  END IF;
END//
DELIMITER ;

SELECT 'v_node_status OK' AS verdict;

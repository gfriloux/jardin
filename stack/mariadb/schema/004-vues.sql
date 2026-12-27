-- =====================================================================
--  Jardin — vues de lecture
--
--  Toute l'intelligence du schéma est ici : les tables de faits ne
--  connaissent que des voies, ce sont les vues qui rattachent chaque
--  mesure au point, à la zone et au nom qui étaient en vigueur AU MOMENT
--  de la mesure.
--
--  Conséquence : recâbler une voie n'altère pas une seule ligne
--  d'historique, et l'historique reste correctement attribué.
-- =====================================================================

SET NAMES utf8mb4;

-- ---------------------------------------------------------------------
-- La vue de base. C'est elle qu'on interroge, jamais `measurement`.
--
-- La jointure est en LEFT : une mesure arrivée sur une voie non encore
-- déclarée reste visible, simplement sans nom ni zone. Perdre une mesure
-- parce qu'une déclaration manque serait le mauvais arbitrage — c'est le
-- même choix que fait l'importeur avec les nœuds inconnus.
-- ---------------------------------------------------------------------
CREATE OR REPLACE VIEW v_measurement AS
SELECT
  f.received_at,
  n.uid              AS node_uid,
  m.channel,
  mp.id              AS point_id,
  mp.label           AS point_label,
  z.uid              AS zone_uid,
  z.label            AS zone_label,
  mp.depth_cm,
  m.measurement_type,
  m.value,
  m.unit,
  f.seq,
  f.rssi_dbm,
  f.snr_db
FROM measurement m
JOIN frame f ON f.id = m.frame_id
JOIN node  n ON n.id = f.node_id
LEFT JOIN measurement_point mp
       ON mp.node_id = f.node_id
      AND mp.channel = m.channel
      AND f.received_at >= mp.valid_from
      AND (mp.valid_to IS NULL OR f.received_at < mp.valid_to)
LEFT JOIN zone z ON z.id = mp.zone_id;

-- ---------------------------------------------------------------------
-- L'humidité du sol, avec sa valeur calibrée calculée à la volée.
--
-- La calibration n'est jamais écrite dans les données : la corriger
-- recalcule tout l'historique sans migration. Voir ADR-002.
--
-- method = 'linear2pt' : interpolation entre deux points, params
--   {"dry": <ADC sol sec>, "wet": <ADC sol sature>}
-- La valeur d'ADC DESCEND quand l'humidite monte, d'ou (dry - value).
-- ---------------------------------------------------------------------
CREATE OR REPLACE VIEW v_soil_moisture AS
SELECT
  vm.received_at,
  vm.node_uid,
  vm.channel,
  vm.point_label,
  vm.zone_uid,
  vm.zone_label,
  vm.depth_cm,
  vm.value AS raw,
  CASE
    WHEN c.method = 'linear2pt'
     AND CAST(JSON_VALUE(c.params, '$.dry') AS DOUBLE)
       > CAST(JSON_VALUE(c.params, '$.wet') AS DOUBLE)
    THEN GREATEST(0, LEAST(100,
           100.0 * (CAST(JSON_VALUE(c.params, '$.dry') AS DOUBLE) - vm.value)
                 / (CAST(JSON_VALUE(c.params, '$.dry') AS DOUBLE)
                  - CAST(JSON_VALUE(c.params, '$.wet') AS DOUBLE))))
  END AS moisture_pct,
  vm.rssi_dbm,
  vm.snr_db
FROM v_measurement vm
LEFT JOIN calibration c
       ON c.point_id = vm.point_id
      AND vm.received_at >= c.valid_from
      AND (c.valid_to IS NULL OR vm.received_at < c.valid_to)
WHERE vm.measurement_type = 'soil_moisture';

-- ---------------------------------------------------------------------
-- Le câblage courant : ce qui est branché où, en ce moment.
-- C'est la vue à consulter avant d'aller débrancher quoi que ce soit.
-- ---------------------------------------------------------------------
CREATE OR REPLACE VIEW v_current_wiring AS
SELECT
  n.uid        AS node_uid,
  mp.channel,
  mp.label     AS point_label,
  cc.measurement_type,
  z.uid        AS zone_uid,
  mp.depth_cm,
  ST_X(mp.position) AS pos_x_m,
  ST_Y(mp.position) AS pos_y_m,
  mp.valid_from AS declared_since
FROM measurement_point mp
JOIN node n ON n.id = mp.node_id
JOIN zone z ON z.id = mp.zone_id
-- Le type vient de la convention de nommage des voies, pas d'une
-- déclaration : le préfixe le plus long l'emporte.
LEFT JOIN channel_convention cc
       ON mp.channel LIKE CONCAT(cc.prefix, '%')
      AND CHAR_LENGTH(cc.prefix) = (
            SELECT MAX(CHAR_LENGTH(c2.prefix))
              FROM channel_convention c2
             WHERE mp.channel LIKE CONCAT(c2.prefix, '%'))
WHERE mp.valid_to IS NULL
ORDER BY n.uid, mp.channel;

-- ---------------------------------------------------------------------
-- Contrôle de cohérence géométrique.
--
-- L'appartenance à une zone est une décision, pas un calcul — mais si
-- la position tombe hors de la zone déclarée, c'est probablement une
-- erreur de saisie. Cette vue les liste, elle n'interdit rien.
-- ---------------------------------------------------------------------
CREATE OR REPLACE VIEW v_placement_anomalies AS
SELECT
  n.uid  AS node_uid,
  mp.channel,
  mp.label AS point_label,
  z.uid  AS zone_uid,
  ST_X(mp.position) AS pos_x_m,
  ST_Y(mp.position) AS pos_y_m,
  'position hors de la zone declaree' AS anomalie
FROM measurement_point mp
JOIN node n ON n.id = mp.node_id
JOIN zone z ON z.id = mp.zone_id
WHERE mp.position IS NOT NULL
  AND mp.valid_to IS NULL
  AND NOT ST_Contains(z.boundary, mp.position);

-- ---------------------------------------------------------------------
-- L'état de chaque nœud : parle-t-il encore ? Voir ADR-022.
--
-- Un nœud est `muet` quand l'âge de sa dernière trame dépasse un
-- MULTIPLE DE SON PROPRE INTERVALLE D'ÉMISSION, tel qu'on l'observe dans
-- `frame.received_at`. Ni délai fixe, ni période annoncée : la trame
-- n'annonce rien, et un délai fixe serait à re-régler le jour où le deep
-- sleep fera passer la période d'une minute à un quart d'heure.
--
-- L'intervalle habituel est la MÉDIANE des écarts entre trames
-- consécutives, sur les 20 dernières trames du nœud. La médiane, pas la
-- moyenne : une trame perdue double un écart, un silence d'une nuit en
-- produit un énorme, et ni l'un ni l'autre ne doit déplacer la mesure.
-- Il faudrait que la moitié des écarts de la fenêtre soient faux pour
-- qu'elle bouge.
--
-- `seq` n'intervient pas : seul compte le temps entre deux réceptions.
-- Un nœud qui redémarre et repart à 0 reste donc `ok`.
--
-- Trois états :
--   ok       la dernière trame est assez récente ;
--   muet     son âge dépasse le seuil ;
--   inconnu  moins de `min_frames` trames : pas de quoi juger. C'est
--            aussi l'état d'un nœud déclaré qui n'a jamais émis, dont
--            `last_frame_at` est alors NULL.
--
-- Les trois réglages :
--   silence_multiple  dans `reglage`, ci-dessous ;
--   min_frames        dans `reglage`, ci-dessous ;
--   la fenêtre        le `OFFSET 19` de `borne` : la 20e trame la plus
--                     récente. MariaDB n'accepte qu'un littéral à cet
--                     endroit, d'où sa place à part.
-- Les changer, c'est modifier ce fichier et le rejouer sur la base — il
-- ne contient que des CREATE OR REPLACE. Le tableau de bord lit `state`
-- et ne connaît aucun de ces nombres.
--
-- Tout est en UTC, comme `received_at` : d'où UTC_TIMESTAMP() et pas
-- NOW(), qui suivrait le fuseau du serveur.
--
-- Un nœud retiré du service (`decommissioned_on` passé) n'est pas listé :
-- son silence est voulu.
-- ---------------------------------------------------------------------
CREATE OR REPLACE VIEW v_node_status AS
WITH
reglage AS (
  SELECT 5 AS silence_multiple,
         5 AS min_frames
),
-- Par nœud, l'instant de sa 20e trame la plus récente : c'est le début de
-- la fenêtre. NULL s'il en a moins de 20, et on les prend alors toutes.
-- L'index (node_id, received_at) y répond sans parcourir l'historique.
borne AS (
  SELECT n.id AS node_id,
         (SELECT f.received_at
            FROM frame f
           WHERE f.node_id = n.id
           ORDER BY f.received_at DESC
           LIMIT 1 OFFSET 19) AS window_start
    FROM node n
),
recent AS (
  SELECT f.node_id,
         f.received_at,
         LAG(f.received_at) OVER (PARTITION BY f.node_id
                                  ORDER BY f.received_at, f.id) AS previous_at
    FROM frame f
    JOIN borne b ON b.node_id = f.node_id
   WHERE b.window_start IS NULL OR f.received_at >= b.window_start
),
-- MEDIAN n'existe qu'en fonction de fenêtre : elle rend la même valeur sur
-- chaque ligne du nœud, et DISTINCT n'en garde qu'une. La première trame de
-- la fenêtre n'a pas de précédente, son écart est NULL et MEDIAN l'ignore.
rythme AS (
  SELECT DISTINCT
         r.node_id,
         COUNT(*)           OVER (PARTITION BY r.node_id) AS frames_considered,
         MAX(r.received_at) OVER (PARTITION BY r.node_id) AS last_frame_at,
         MEDIAN(TIMESTAMPDIFF(MICROSECOND, r.previous_at, r.received_at) / 1e6)
                            OVER (PARTITION BY r.node_id) AS typical_interval_s
    FROM recent r
)
SELECT
  n.id                                                  AS node_id,
  n.uid                                                 AS node_uid,
  y.last_frame_at,
  TIMESTAMPDIFF(SECOND, y.last_frame_at, UTC_TIMESTAMP()) AS age_s,
  COALESCE(y.frames_considered, 0)                      AS frames_considered,
  ROUND(y.typical_interval_s, 1)                        AS typical_interval_s,
  ROUND(g.silence_multiple * y.typical_interval_s)      AS silence_threshold_s,
  CASE
    WHEN COALESCE(y.frames_considered, 0) < g.min_frames THEN 'inconnu'
    WHEN TIMESTAMPDIFF(SECOND, y.last_frame_at, UTC_TIMESTAMP())
         > g.silence_multiple * y.typical_interval_s     THEN 'muet'
    ELSE 'ok'
  END                                                   AS state
FROM node n
CROSS JOIN reglage g
LEFT JOIN rythme y ON y.node_id = n.id
WHERE n.decommissioned_on IS NULL
   OR n.decommissioned_on > UTC_DATE();

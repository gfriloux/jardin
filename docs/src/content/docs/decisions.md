---
title: Décisions d'architecture
description: Les choix structurants, leur contexte, leurs conséquences et ce qui les ferait changer.
---

Chaque décision note ce qui la **remettrait en cause**. Une décision sans
condition de révision est un dogme, et un dogme dans un projet de jardin finit
toujours par coûter un week-end.

**Statuts :** ✅ actée · 🔄 provisoire, révision planifiée · ❓ ouverte

---

## ADR-001 — LoRa point-à-point plutôt que LoRaWAN

**Statut :** ✅ actée · 13 août 2026

**Contexte.** Le terrain est privé, on parle de 5 à 20 nœuds à terme, et les
mesures sont périodiques et minuscules. LoRaWAN apporte l'adressage, la
sécurité, l'itinérance et la gestion de flotte — dont rien n'est nécessaire ici.

**Décision.** LoRa brut, protocole maison très simple, MQTT côté passerelle.

**Conséquences.**

- Pas de serveur de réseau à héberger, pas de clés à provisionner, pas de
  *join procedure* à déboguer.
- Le rapport cyclique EU868 reste à notre charge : c'est au firmware de le
  respecter.
- Pas de chiffrement au départ. Acceptable : les données sont des taux
  d'humidité de fraisiers. À revoir si des actionneurs entrent dans la boucle
  (voir [O9](/objectifs/o9-irrigation/)) — commander une électrovanne par radio
  non authentifiée serait une autre affaire.

**Ce qui la changerait.** Passer la cinquantaine de nœuds, vouloir profiter
d'une infrastructure LoRaWAN existante (TTN), ou avoir besoin d'actionneurs
commandés à distance.

---

## ADR-002 — On stocke la valeur ADC brute

**Statut :** ✅ actée · 13 août 2026

**Contexte.** Une sonde capacitive produit une grandeur électrique. La
convertir en pourcentage d'humidité suppose de connaître le type de sol, sa
composition, sa salinité, la profondeur, le modèle de sonde et son implantation.
Aucune de ces informations n'est connue aujourd'hui, et plusieurs varieront dans
le temps.

**Décision.** La mesure stockée est le nombre d'ADC, avec `unit = raw`. La
calibration est une couche dérivée, appliquée à la lecture.

**Conséquences.**

- Les premiers graphes seront des nombres sans signification physique. C'est
  assumé : leur **forme** est déjà exploitable.
- Le jour où la calibration change, tout l'historique se recalcule.
- Deux entités par sonde côté Home Assistant : la brute et la calibrée.

**Ce qui la changerait.** Rien. C'est le genre de décision qu'on ne regrette
jamais — l'inverse, si.

---

## ADR-003 — Modèle de données générique

**Statut :** ✅ actée · 13 août 2026

**Contexte.** L'objectif n'est pas « des sondes pour les fraisiers » mais « un
réseau de télémétrie du terrain ». Un schéma qui code en dur l'humidité du sol
condamne à une migration au premier capteur de température.

**Décision.** Le tuple `node_id / sensor_id / timestamp / measurement_type /
value / unit`. Le serveur ignore le matériel qui produit la mesure.

**Conséquences.** Voir [le modèle de données](/projet/modele-de-donnees/).
Coût : un peu plus de cérémonie que « une colonne par capteur ». Bénéfice : un
nouveau type de capteur ne touche pas au serveur.

**Ce qui la changerait.** Rien de prévu.

---

## ADR-004 — Deux cartes identiques, pas de passerelle LoRaWAN

**Statut :** 🔄 provisoire · révision à [O7](/objectifs/o7-mise-au-jardin/)

**Contexte.** Une vraie passerelle SX1302/SX1303 coûte 100 € et plus. L'objectif
du POC est de démontrer que le lien fonctionne, pas d'exploiter un réseau.

**Décision.** Deux cartes identiques : `NODE-001` dans le jardin,
`GATEWAY-001` branchée en USB sur le PC. La seconde carte est un récepteur LoRa
minimal.

**Conséquences.**

- Un seul canal, un seul facteur d'étalement à la fois, pas de réception
  simultanée de plusieurs nœuds sur des réglages différents.
- Suffisant jusqu'à quelques nœuds qui se partagent le même réglage radio.
- Rien n'est jeté quand on changera : la carte devient un nœud de plus.

**Ce qui la changerait.** Plus de trois ou quatre nœuds, ou des collisions
observées.

---

## ADR-005 — Firmware en PlatformIO + Arduino + RadioLib

**Statut :** ✅ actée · 13 août 2026

**Contexte.** Trois options : PlatformIO/Arduino avec RadioLib, ESP-IDF nu, ou
Rust `esp-hal`.

**Décision.** PlatformIO + framework Arduino + RadioLib.

**Pourquoi.** RadioLib gère très bien le SX1262 des cartes Heltec V3 et
l'écosystème d'exemples est massif — ce qui compte quand la carte est un clone
au brochage à vérifier. `platformio-core` est packagé dans nixpkgs, donc le
devshell reste propre. Les deux alternatives sont meilleures sur le long terme
mais coûtent du temps là où on veut aller vite : ESP-IDF sur la gestion du deep
sleep, Rust sur un écosystème Heltec V3 bien moins balisé.

**Conséquences.** La couche Arduino masque une partie du contrôle fin de
l'alimentation et du sommeil, ce qui se paiera peut-être à
[O6](/objectifs/o6-autonomie/). On accepte de migrer vers ESP-IDF à ce
moment-là si les chiffres de consommation ne tiennent pas.

**Ce qui la changerait.** Une consommation en deep sleep qu'on n'arrive pas à
faire descendre sous quelques centaines de µA.

---

## ADR-006 — Collecteur en Rust

**Statut :** ✅ actée · 13 août 2026

**Contexte.** Le collecteur lit la liaison série de `GATEWAY-001`, horodate,
publie en MQTT et écrit l'archive NDJSON. C'est un daemon qui doit tourner des
mois sans surveillance.

**Décision.** Rust — `serialport` + `rumqttc`.

**Pourquoi.** Un binaire unique sans runtime, packageable aussi bien en
dérivation Nix qu'en image de conteneur minimale. Le programme est petit et son
domaine est stable : c'est exactement le cas où le coût d'entrée de Rust est le
plus faible et son bénéfice de robustesse le plus direct.

**Conséquences.**

- `serialport` se lie à `libudev` — `pkg-config` et `udev` sont dans le
  devshell, et devront l'être aussi dans l'image de build.
- Depuis [ADR-011](#adr-011--la-stack-serveur-est-un-jeu-de-conteneurs), la
  cible de déploiement est un conteneur plutôt qu'un service systemd. Le choix
  de Rust n'en est pas affecté : un binaire statique dans une image `scratch`
  ou `distroless` est ce qui se conteneurise le mieux.

**Ce qui la changerait.** Rien de prévu.

---

## ADR-007 — Home Assistant via MQTT discovery

**Statut :** 🔄 **révisée le 13 août 2026** — voir
[ADR-012](#adr-012--larchive-ndjson-est-le-bus-mqtt-sort-du-chemin-principal)
et [ADR-014](#adr-014--grafana-dabord-interface-maison-différée)

**Contexte.** Trois familles d'options : une TSDB dédiée avec Grafana
(InfluxDB, ou PostgreSQL/TimescaleDB), ou Home Assistant.

**Décision.** Home Assistant, alimenté par MQTT discovery, plus une archive
NDJSON brute sur disque en parallèle.

**Pourquoi.** Les entités apparaissent seules, l'historique, les graphes et les
automatisations sont fournis, et surtout : [O9](/objectifs/o9-irrigation/)
devient presque gratuit le jour où on y arrivera, alors qu'avec Grafana il
faudrait construire toute la couche de commande.

**Conséquences.**

- Le recorder de Home Assistant est fait pour de l'état d'entité, pas pour de
  l'analyse au long cours : purges agressives par défaut, requêtes croisées
  pénibles. D'où l'archive NDJSON, qui n'est pas une redondance mais **la**
  source de vérité pour l'analyse de calibration.
- Ne pas annoncer de `device_class` ni d'unité sur les valeurs brutes.

**Ce qui l'a changée.** Un objectif exprimé après coup : construire une **carte
du jardin**, y placer les sondes, et faire tourner des algorithmes par zone.
Home Assistant n'a aucun modèle spatial — ses « zones » sont des pièces
logiques, sans géométrie ni coordonnées, et son recorder n'a pas de capacité de
requête spatiale. La carte `picture-elements` affiche, elle n'analyse pas. Les
algorithmes finiraient en composant Python maison branché sur HA : écrire le
système soi-même, mais dans un carcan.

**Où en est HA aujourd'hui.** Hors du chemin principal, conservé dans le
`compose.yaml` derrière un profil `ha`. Il reste bon à ce pour quoi il avait été
choisi — automatisations, reprise en main manuelle, notifications mobiles — et
pourrait revenir pour la commande d'arrosage de [O9](/objectifs/o9-irrigation/),
alimenté par une sortie MQTT ajoutée au collecteur. Rien n'est fermé.

---

## ADR-008 — Le POC tourne sur le PC de dev

**Statut :** 🔄 provisoire · **remplacée en partie par
[ADR-011](#adr-011--la-stack-serveur-est-un-jeu-de-conteneurs)** · 13 août 2026

**Contexte.** Le serveur définitif n'est pas choisi.

**Décision.** Pendant le POC, `GATEWAY-001`, le collecteur, le broker et Home
Assistant tournent sur le poste de développement.

**Conséquences.** Pas de mesures la nuit quand le PC est éteint, ce qui est
gênant pour observer un cycle d'assèchement complet.

**Ce qui a changé.** La question « quelle machine ? » a perdu son caractère
structurant : ADR-011 rend la stack portable, donc la migration devient un
`docker compose up` ailleurs. Ce qui reste à décider à
[O7](/objectifs/o7-mise-au-jardin/) est un choix d'exploitation — quelle
machine reste allumée — et non plus un choix d'architecture.

---

## ADR-009 — Un nœud central câblé, pas plusieurs petits nœuds radio

**Statut :** ✅ actée pour la zone fraisiers · ❓ ouverte pour le reste du terrain

**Contexte.** Deux architectures possibles.

```text
Option A                          Option B
sondes ─câbles─> boîtier unique   [sondes] → [nœud LoRa] )))
                                  [sondes] → [nœud LoRa] )))  → passerelle
                                  [sondes] → [nœud LoRa] )))
```

**Décision.** Option A pour l'allée de 15 m.

**Pourquoi.** Une seule batterie, une seule alimentation solaire, un seul
boîtier, un seul point de panne, une seule maintenance. L'option B multiplie
tout ça pour couvrir une distance que du câble couvre très bien.

**Conséquences.** Il faut tirer les câbles, et une sonde analogique au bout de
plusieurs mètres n'est pas triviale — c'est le risque principal de
[O7](/objectifs/o7-mise-au-jardin/).

**Ce qui la changerait.** L'extension à d'autres zones du terrain (potager,
verger) basculera naturellement vers B : un nœud par zone, chacun en option A
localement. Les deux options coexisteront.

---

## ADR-010 — Documentation Astro Starlight, environnement Nix

**Statut :** ✅ actée · 13 août 2026

**Contexte.** Le projet va s'étaler sur des mois, avec des interruptions
longues. Ce qui n'est pas écrit sera reperdu.

**Décision.** Un `flake.nix` fournissant tout l'outillage (Node, PlatformIO,
Rust, mosquitto), et une documentation Astro Starlight versionnée avec le code
dans `docs/`.

**Conséquences.** `nix develop` suffit à reprendre le projet six mois plus tard
sans rien réinstaller. La doc n'est pas un sous-produit : un objectif n'est
tenu que quand sa page est écrite.

**Ce qui la changerait.** Rien de prévu.

---

## ADR-011 — La stack serveur est un jeu de conteneurs

**Statut :** ✅ actée · 13 août 2026

**Contexte.** [ADR-008](#adr-008--le-poc-tourne-sur-le-pc-de-dev) laissait
ouverte la question de la machine hôte, à trancher en
[O7](/objectifs/o7-mise-au-jardin/) : poste de développement, machine NixOS
existante, ou Raspberry Pi dédié. Trancher tôt aurait figé le déploiement ;
trancher tard laissait planer une migration douloureuse.

**Décision.** La partie serveur — broker MQTT, Home Assistant, collecteur — est
décrite dans un `stack/compose.yaml` unique. Le choix de la machine devient une
question d'exploitation, plus une question d'architecture.

**Pourquoi.** C'est ce qui rend la solution pérenne : le même fichier tourne
sur le poste de développement aujourd'hui, sur un Raspberry Pi cet hiver, sur
autre chose dans trois ans. La migration se réduit à copier un répertoire et
relancer `docker compose up`.

**Conséquences.**

- **Le collecteur doit accéder au port série depuis un conteneur.** C'est la
  contrainte réelle introduite par ce choix : `devices: [/dev/…]` dans le
  compose, et surtout une **règle udev donnant un nom stable** à la passerelle,
  sinon `ttyUSB0` devient `ttyUSB1` au premier rebranchement et le conteneur
  refuse de démarrer. Détail dans `stack/README.md`.
- **Le collecteur devient une image, pas un binaire système.** Cela ne
  contredit pas [ADR-006](#adr-006--collecteur-en-rust) : un binaire Rust
  statique dans une image `scratch` ou `distroless` est précisément ce qui se
  conteneurise le mieux. Nix peut d'ailleurs construire l'image directement
  avec `dockerTools.buildLayeredImage`, sans Dockerfile, ce qui préserve la
  reproductibilité.
- **L'archive NDJSON reste hors volume Docker**, en clair sur l'hôte dans
  `stack/data/`. C'est la source de vérité de l'analyse de calibration : elle
  doit survivre à un `docker compose down -v` distrait.
- **Le broker n'est publié que sur la boucle locale.** Il accepte les
  connexions anonymes ; l'exposer au réseau permettrait à n'importe quel
  appareil du LAN d'injecter de fausses mesures. Home Assistant et le
  collecteur l'atteignent par le réseau interne de la stack.

**Ce qui la changerait.** Un besoin d'intégration système poussée qui rendrait
le conteneur plus gênant qu'utile — auquel cas la cible naturelle serait un
module NixOS, et le collecteur Rust s'y prêterait tout aussi bien.

---

## ADR-012 — L'archive NDJSON est le bus, MQTT sort du chemin principal

**Statut :** ✅ actée · 13 août 2026

**Contexte.** MQTT avait été retenu comme transport entre le collecteur et Home
Assistant. Avec un seul producteur et un seul consommateur, son apport de
découplage était mince : il était surtout **l'adaptateur de Home Assistant**.
Or [ADR-007](#adr-007--home-assistant-via-mqtt-discovery) a été révisée.

**Décision.** Le collecteur n'écrit que l'archive NDJSON. Un **importeur**
séparé relit l'archive et alimente MariaDB.

```text
collecteur ──> NDJSON ──> importeur ──> MariaDB ──> Grafana
              (vérité)    (rejouable)
```

**Pourquoi.** Le collecteur ne connaît ni SQL ni MQTT : il sait écrire des
lignes. Comme l'archive contient le brut, **rejouer tout l'historique après un
changement de calibration est un réimport**, sans code supplémentaire — c'est
exactement ce que promettait [ADR-002](#adr-002--on-stocke-la-valeur-adc-brute).
La base peut tomber, être migrée ou changée de moteur sans qu'on perde quoi que
ce soit.

**Conséquences.**

- Un conteneur de moins dans le chemin principal (le broker).
- Deux processus au lieu d'un, mais **une seule image** : le binaire Rust
  expose deux sous-commandes, `collect` et `import`.
- L'idempotence du réimport repose sur l'unicité de `(source_file,
  source_line)` dans la table `frame`. C'est ce qui rend le rejeu sûr.
- MQTT reste ajoutable comme **sortie supplémentaire** du collecteur, sans rien
  casser, si Home Assistant revient pour [O9](/objectifs/o9-irrigation/).

**Ce qui la changerait.** L'arrivée de plusieurs consommateurs temps réel
indépendants — c'est là que MQTT reprendrait tout son sens.

---

## ADR-013 — MariaDB plutôt que PostgreSQL

**Statut :** ✅ actée · 13 août 2026

**Contexte.** Le besoin exprimé — carte du terrain, positions des sondes, zones
et algorithmes par zone — appelle une base capable de géométrie. Le réflexe
serait PostgreSQL avec PostGIS.

**Décision.** MariaDB.

**Pourquoi.**

- **Le spatial nécessaire y est.** Types `POINT` et `POLYGON`, index `SPATIAL`
  sur InnoDB, et les fonctions utiles : `ST_Contains`, `ST_Within`,
  `ST_Distance`, `ST_Intersects`. « Cette sonde est-elle dans cette zone » est
  du natif.
- **Ce que PostGIS a en plus ne sert pas ici.** Calculs géodésiques sur
  sphéroïde, transformations de projections, raster : les zones sont en
  **repère local, en mètres**. Pour un jardin, la courbure de la Terre
  n'intervient pas.
- **Le volume est négligeable** : 20 sondes toutes les 5 minutes ≈ 2 millions
  de lignes par an.
- **L'exploitation prime, à équivalence technique.** Les montées de version
  majeures de PostgreSQL sont pénibles, et c'est le moteur que l'auteur du
  projet connaît le moins. Quand deux options se valent, celle qu'on sait
  exploiter gagne.

**Conséquences.**

- Le choix est **peu risqué et réversible** : la base n'est qu'un index dérivé
  de l'archive (ADR-012). Migrer, c'est vider et réimporter.
- Les vues utilisent `JSON_VALUE`, disponible à partir de MariaDB 10.9 — l'image
  est épinglée sur `mariadb:11`.
- Pas de kriging ni d'interpolation en base. Ce n'est pas un manque : voir
  l'avertissement sur les zones dans
  [le modèle de données](/projet/modele-de-donnees/#les-zones).

**Ce qui la changerait.** Un besoin réel de géodésie ou de raster, ce qui
supposerait de sortir de l'échelle du jardin.

---

## ADR-014 — Grafana d'abord, interface maison différée

**Statut :** ✅ actée · 13 août 2026

**Contexte.** L'objectif à terme est une carte du jardin avec les sondes
positionnées et des algorithmes de zones. Aucun logiciel libre ne fait
exactement cela : [farmOS](https://farmos.org/model/) est le plus proche sur la
géométrie — ses *land assets* portent une géométrie dessinée sur carte et ses
*data streams* reçoivent des séries temporelles par API — mais c'est un système
de tenue de registre agricole : il stocke et affiche, il n'analyse pas.
ThingsBoard est fort sur les règles, faible sur la géométrie de jardin, et son
stockage est PostgreSQL.

**Décision.** Grafana sur MariaDB pendant tout le POC, aucune ligne de
frontend. Interface maison différée à [O8](/objectifs/o8-exploitation/).

**Pourquoi.** **La carte ne sert à rien avant d'avoir assez de sondes.** Avec
trois sondes alignées, une carte est une décoration : on voit trois points dont
on connaît déjà les valeurs. Les zones ne deviennent un objet utile que
lorsqu'il y en a plusieurs, instrumentées différemment — soit O7 au plus tôt. Et
à ce moment-là, on saura ce qu'on veut y voir, ce qui est le
[principe 5](/projet/principes/#5-on-ne-résout-pas-un-problème-avant-de-lavoir-rencontré).

**Conséquences.**

- Source de données MySQL/MariaDB native dans Grafana, provisionnée par
  fichier — rien à cliquer.
- Le panneau **Canvas** permet déjà de poser des éléments sur une image de fond :
  une carte grossière du jardin, sans code.
- Le modèle de données prévoit les zones **dès maintenant**, ce qui évite une
  migration douloureuse le jour où l'interface arrive.

**Ce qui la changerait.** Le moment où les zones auront un sens : assez de
sondes, réparties sur plusieurs zones, avec des comportements différents.

---

## ADR-015 — On détecte un seuil, on ne mesure pas une humidité

**Statut :** ✅ actée · 15 août 2026

**Contexte.** La caractérisation de [O1](/objectifs/o1-une-sonde/) a produit des
chiffres flatteurs : 1481 points de dynamique entre terre sèche et terre
saturée, 3 points de bruit instantané, des sondes qui divergent de moins de 8
points. La tentation qui vient avec est de raffiner — étalonner chaque sonde,
contrôler le décalage des canaux d'ADC, imposer une profondeur de pose au
millimètre.

Cette tentation confond la qualité de l'instrument avec le besoin.

**Décision.** Le système répond à une question binaire : **faut-il arroser ?**
Il ne prétend pas mesurer un taux d'humidité, ni maintenant ni plus tard.

**Pourquoi.** Personne ne consultera un pourcentage. Ce qu'on veut savoir, c'est
si la terre est devenue sèche au point qu'il faille intervenir — une décision à
deux issues, dont le seuil se découvrira en regardant sécher le sol réel, pas en
raffinant l'électronique sur une table.

**Conséquences.**

- **Ce que ça retire du travail.** L'étalonnage par sonde n'a pas lieu d'être :
  8 points de divergence sur 1481 sont sans effet sur un seuil. Le décalage des
  canaux d'ADC1 ne sera pas mesuré. Le gabarit de profondeur envisagé pour la
  pose devient superflu — un centimètre d'écart vaut une centaine de points,
  soit 7 % de la plage, invisible pour une décision grossière.
- **Ce que ça promeut.** La **fiabilité dans la durée** passe devant la
  justesse : une sonde qui dérive de 5 % par an est un problème, une sonde qui
  lit 8 points à côté n'en est pas un.
- **Le risque dominant devient la
  [sonde déchaussée](/materiel/risques/#une-sonde-déchaussée-est-indétectable)**,
  qui lit comme une terre sèche et déclencherait donc un arrosage permanent.
  C'est le seul écart qui trompe la décision au lieu de la nuancer.
- Le seuil lui-même est un résultat de [O8](/objectifs/o8-exploitation/),
  obtenu en observant des courbes d'assèchement réelles sur plusieurs semaines.
  Il n'est pas dérivable des mesures de table.
- L'[ADR-002](#adr-002--on-stocke-la-valeur-adc-brute) s'en trouve renforcée :
  puisque le seuil est empirique et révisable, stocker le brut permet de le
  changer d'avis sans perdre l'historique.

**Ce qui la changerait.** Un usage qui demanderait une grandeur physique
comparable entre jardins ou publiable — pilotage agronomique fin, comparaison
avec des données externes. Rien de tel n'est au programme.

---

## ADR-016 — Le seuil d'arrosage est un réglage par zone, pas une constante

**Statut :** ✅ actée · 15 août 2026

**Contexte.** [L'ADR-015](#adr-015--on-détecte-un-seuil-on-ne-mesure-pas-une-humidité)
pose que le système détecte un seuil. Restait à savoir d'où sort ce seuil, et
comment il encaisse tout ce qui fait qu'une valeur brute n'est pas comparable
d'un point à l'autre du jardin :

- la divergence entre sondes — mesurée à moins de 8 points en
  [O3](/objectifs/o3-calibration/), donc négligeable ;
- la profondeur de pose, qui vaut de l'ordre de cent points par centimètre ;
- le type de sol, qui change d'une planche à l'autre ;
- et surtout **les besoins de la plante**, qui n'ont aucune raison d'être les
  mêmes pour des fraisiers et pour un pied qui veut la terre humide.

**Décision.** Le seuil de déclenchement est une **propriété de la zone**,
pré-remplie par une valeur par défaut et modifiable à l'usage. Une surcharge par
sonde reste possible, pour absorber une profondeur de pose atypique.

**Pourquoi.** Le seuil se règle contre la seule référence qui compte : **l'état
de la plante**. Si les fraisiers souffrent alors que la sonde annonce 2400, on
descend le seuil de cette zone et on n'a plus jamais à se demander pourquoi.

Ce faisant, **tous les termes d'erreur disparaissent d'un coup** — divergence,
profondeur, type de sol, modèle de sonde. Ils sont absorbés par le réglage, sans
jamais avoir besoin d'être mesurés séparément. C'est ce qui rend inutile la
calibration par sonde que O3 envisageait.

**Conséquences.**

- Les seuils vivent en base, à côté des zones, et s'appliquent **à la lecture**
  comme la calibration de
  [l'ADR-002](#adr-002--on-stocke-la-valeur-adc-brute). Les changer ne réécrit
  rien : l'historique reste brut, et se relit avec le seuil du jour.
- L'appartenance d'une sonde à une zone est déjà **déclarée et datée** dans le
  [modèle de données](/projet/modele-de-donnees/#les-zones). Le seuil suit la
  même logique : une valeur, une date d'entrée en vigueur.
- **Deux seuils, pas un.** Un seuil unique fait battre la commande : le sol
  repasse au-dessus dès l'arrosage, puis redescend. Il faut un seuil de
  déclenchement et un seuil d'arrêt plus haut, ou un délai minimal entre deux
  arrosages. La mesure de O1 le confirme — la sonde **descend deux à trois fois
  plus vite qu'elle ne remonte**, donc le retour au sec est lent et l'humidité
  après arrosage est trompeuse.
- La granularité est la **zone**, pas la sonde. Avec 8 points de divergence pour
  1481 de dynamique, un réglage par sonde serait un bouton de plus à entretenir
  pour un effet non mesurable. La surcharge par sonde existe pour la profondeur,
  pas pour la sonde elle-même.

**Ce qui la changerait.** Rien de prévisible. Si un jour un seuil unique
suffisait à tout le jardin, le réglage par zone resterait compatible — il
serait simplement partout identique.

## ADR-017 — On déclare des points de mesure, pas des sondes

**Statut :** ✅ actée · 30 août 2026

**Contexte.** Le schéma distinguait trois objets : le nœud, la **sonde** en tant
qu'objet physique, et la voie sur laquelle elle est branchée. Deux tables de
liaison datées reliaient les trois, et le modèle de données imposait une règle
de survie : écrire le `uid` de chaque sonde **sur la sonde**, au marqueur
indélébile, faute de quoi les mesures ne seraient plus attribuables.

La première déclaration réelle, le 30 août 2026, a mis cette règle à l'épreuve
et elle n'a pas tenu.

**Décision.** La sonde cesse d'être un objet suivi. On déclare des **points de
mesure** : une voie d'un nœud, avec son nom d'affichage et sa zone, daté.

Les tables `sensor`, `sensor_attachment` et `sensor_placement` disparaissent au
profit d'une seule, `measurement_point`.

**Pourquoi.**

- **Les sondes sont interchangeables, et c'est mesuré.**
  [O3](/objectifs/o3-calibration/#résultats) a relevé 7,8 points de divergence
  maximale entre les trois — et a montré que cet écart n'est *même pas
  attribuable aux sondes*, puisque leur classement s'inverse entre deux milieux.
  Leur donner une identité prétendait distinguer des objets démontrés
  indistinguables.
- **Un identifiant invérifiable est pire que pas d'identifiant.** Tant que
  l'étiquette n'est pas physiquement sur l'objet, la déclaration est une
  fiction — mais une fiction qui a l'autorité d'une ligne en base.
- **On change un pneu sans le baptiser.** Le remplacement d'une sonde morte est
  une opération d'entretien, pas un événement de modélisation. Exiger une
  écriture SQL et un coup de marqueur à chaque remplacement, c'est une corvée
  récurrente pour une information que personne n'ira lire.

**Le contre-argument, et pourquoi il n'a pas emporté la décision.** Une sonde
neuve remplaçant une sonde vieillie peut produire un décrochage franc dans la
série — et sur une courbe, un remplacement de sonde ressemble à un assèchement
brutal. Les 7,8 points de O3 ne couvrent pas ce cas : ils ont été mesurés entre
trois sondes **neuves**.

L'objection est réelle, mais elle ne justifie pas de suivre les sondes : la date
du recâblage suffit à expliquer le décrochage, et elle tombe gratuitement de
`measurement_point.valid_from`. On garde le fait utile sans l'objet inutile.

**Conséquences.**

- **Les dates restent, et changent de sens.** Elles ne suivent plus du matériel
  mais du **câblage**. Sans elles, déclarer une voie dans une nouvelle zone
  réattribuerait tout l'historique passé à cette zone, silencieusement.
- **Le type de mesure ne se déclare pas sur le point.** Il se déduit du nom de
  la voie via `channel_convention` — `soil-` donne `soil_moisture`. Le redire
  sur le point créerait deux sources de vérité capables de diverger sans que
  rien ne le signale.
- **La calibration porte sur le point**, plus sur la sonde. C'est d'ailleurs
  plus juste depuis [l'ADR-015](#adr-015--on-détecte-un-seuil-on-ne-mesure-pas-une-humidité) :
  ce qui se calibre est « cette voie, à cet endroit », ce qui inclut le sol
  autant que l'électronique.
- **L'intégrité se simplifie.** Il n'y a plus qu'une règle de non-chevauchement
  à tenir — une voie déclarée deux fois — là où il en fallait deux.
- **Le collecteur n'a pas bougé d'une ligne.** Il ne connaît que des voies, et
  n'a jamais touché ces tables. L'archive NDJSON non plus. Le changement s'est
  fait par `db-reset` et réimport, sans migration.

**Ce qui la changerait.** Des capteurs réellement distinguables — un
pluviomètre, une sonde de température, un débitmètre — dont l'exemplaire compte
parce qu'ils se réparent, se réétalonnent ou se garantissent. Le modèle actuel
ne l'interdit pas : il faudrait alors réintroduire une identité d'objet, mais
seulement pour ces capteurs-là, et pour une raison qu'on saurait nommer.

---

## ADR-018 — L'importeur saute une ligne illisible et continue

**Statut :** ✅ actée · 27 décembre 2026 · 🔄 dernière conséquence révisée par
[ADR-021](#adr-021--une-ligne-sans-fin-de-ligne-nest-pas-encore-une-ligne)

**Contexte.** L'archive est un fichier texte, une trame par ligne, que le
collecteur complète et que personne ne réécrit. L'importeur la relit pour
alimenter MariaDB. La question était de savoir ce qu'il fait quand une ligne
n'est pas une trame : du JSON tronqué par une coupure de courant, un octet qui
n'est pas de l'UTF-8, un champ que le firmware aurait changé de type. Il pouvait
la sauter, ou s'arrêter.

**Décision.** L'importeur **saute** la ligne et poursuit. Pour chaque ligne
illisible :

- il l'écrit sur la sortie d'erreur : fichier, numéro de ligne, raison
  (`2026-08/NODE-001.ndjson:2 ignorée (…)`) ;
- il la compte, et le bilan du passage le dit
  (`3 trames importées, 2 lignes illisibles ignorées`) ;
- il **avance le repère** de `import_state` au-delà d'elle ;
- il ne lit l'archive qu'en lecture : la ligne reste telle quelle dans le
  fichier.

Les lignes blanches, elles, sont passées sans bruit.

**Pourquoi.**

- **L'archive ne se réécrit jamais.** Une ligne illisible aujourd'hui le sera
  encore demain : s'arrêter dessus ne l'améliore pas, ça fige tout ce qui la
  suit. Une seule ligne abîmée empêcherait chaque mesure suivante de ce fichier
  d'arriver dans Grafana, et le nœud continuerait d'émettre sans que rien ne le
  dise ailleurs que dans un journal.
- **Sauter ne perd rien.** La ligne est dans l'archive, source de vérité. Le
  repère avance pour ne pas la signaler à chaque passage, mais l'unicité de
  `(source_file, source_line)` et `--rejouer` suffisent à la reprendre : si le
  défaut était dans l'analyse (un champ que l'importeur ne connaissait pas
  encore), on corrige l'analyse, on rejoue, et seules les lignes qui manquaient
  entrent — les autres sont déjà connues et ignorées.
- **C'est la même attitude que le collecteur.** Lui aussi note le bruit de
  démarrage et continue. Une chaîne qui se bloque sur un octet défectueux
  contredit [O5](/objectifs/o5-chaine-de-donnees/).

**Conséquences.**

- Ce qui existait déjà : le saut, le message et l'avancement du repère. Ce que
  cette décision ajoute : le **comptage**, et le cas d'une ligne qui n'est pas
  de l'UTF-8 — l'importeur lisait le fichier entier comme du texte, donc un seul
  octet invalide faisait échouer tout le fichier, et avec `--follow` arrêtait le
  processus à chaque redémarrage. Il lit désormais des octets et juge chaque
  ligne séparément.
- La lecture d'une ligne est une fonction pure, sans base : elle se teste sans
  MariaDB.
- Un défaut de l'analyse se paie en silence **entre deux relectures** : les
  lignes sautées ne reviennent que par `--rejouer`. Le bilan chiffré sur la
  sortie d'erreur est ce qui permet de le remarquer ; il n'y a pas d'alerte
  dessus.
- ~~Une ligne finale coupée **pendant** qu'on la lit était sautée, et le repère
  passait au-delà.~~ Ce n'est plus le cas : une dernière ligne sans `\n` n'est
  pas examinée tant que son fichier peut grandir. Voir
  [ADR-021](#adr-021--une-ligne-sans-fin-de-ligne-nest-pas-encore-une-ligne).

**Ce qui la changerait.** Des lignes illisibles qui deviendraient fréquentes :
elles ne seraient plus un accident mais le symptôme d'un défaut en amont, et
mériteraient une alerte plutôt qu'une ligne de journal.

---

## ADR-019 — L'importeur garde ses deux cadences

**Statut :** ✅ actée · 27 décembre 2026

**Contexte.** L'importeur doit-il tourner en continu, ou par lot périodique ?
Le code offre déjà les deux, et la question était de savoir s'il fallait en
retirer un.

**Ce qui existe.** Sans option, `import` fait **un passage** : il lit tout ce que
l'archive a de neuf, l'écrit, et se termine. Avec `--follow`, il refait un
passage toutes les `--interval` secondes (30 par défaut) sans se terminer.
`stack/compose.yaml` lance l'importeur en `import --follow`, avec
`restart: unless-stopped`. `just col-import` lance un passage depuis le poste.

**Décision.** On garde les deux. Le déploiement utilise `--follow`.

**Pourquoi.**

- **Les deux usages sont réels.** Le passage unique sert à reconstruire — après
  `db-reset`, avec `--rejouer`, ou dans un test — et à n'importe quel
  ordonnanceur extérieur (cron, minuterie systemd) pour qui voudrait le lot
  périodique, sans rien changer au binaire. Le mode continu est ce que la stack
  utilise : une mesure arrive dans Grafana au plus une trentaine de secondes
  après avoir été archivée, sans rien d'autre à configurer.
- **Le surcoût est nul.** Le mode continu n'est qu'une boucle autour du passage
  unique : il n'y a pas deux chemins de code à tenir.

**Conséquences.**

- Chaque passage relit les fichiers d'archive en entier et ne retient que les
  lignes au-delà du repère. À quelques trames par minute, cela reste
  négligeable ; ce n'est pas fait pour des fichiers de plusieurs centaines de
  mégaoctets.
- Les conventions de voies (`channel_convention`) sont rechargées à chaque
  passage : ajouter un préfixe se prend en compte sans redémarrer.
- Une erreur de base de données **arrête** le processus, même avec `--follow`.
  C'est Compose qui le relance. Une ligne illisible, elle, n'arrête rien (voir
  [ADR-018](#adr-018--limporteur-saute-une-ligne-illisible-et-continue)).

**Ce qui la changerait.** Une latence de trente secondes trop longue pour
[O9](/objectifs/o9-irrigation/), ou une archive assez grosse pour que la
relecture complète pèse : on lirait alors à partir de la position dans le
fichier plutôt que de le reprendre en entier.

---

## ADR-020 — Le tableau de bord est provisionné par fichier

**Statut :** ✅ actée · 27 décembre 2026

**Contexte.** Grafana permet de construire un tableau de bord à la main puis de
l'exporter, ou de le décrire dans un fichier que Grafana charge au démarrage. La
question était laquelle des deux démarches le projet suit.

**Ce qui existe.** Le tableau de bord vit dans
`stack/grafana/provisioning/dashboards/vue-ensemble.json`, chargé par un
fournisseur de type `file` (`provider.yaml`) avec `allowUiUpdates: false` et
`disableDeletion: true`. La source de données est provisionnée de la même façon
(`datasources/mariadb.yaml`, `editable: false`). Le dossier est monté en lecture
seule dans le conteneur.

**Décision.** Le fichier fait foi. On ne construit pas le tableau de bord dans
l'interface pour l'exporter ensuite.

**Pourquoi.**

- **La stack se reconstruit de zéro.** C'est la même exigence que pour la base
  ([ADR-012](#adr-012--larchive-ndjson-est-le-bus-mqtt-sort-du-chemin-principal)) :
  un `docker compose up` sur une machine neuve donne le même tableau de bord, sans
  rien cliquer. Un tableau de bord seulement présent dans le volume de Grafana
  disparaît avec lui.
- **Il se relit et se versionne.** Un changement de panneau est un diff dans un
  commit, avec son message.
- **Le piège du fuseau est écrit au même endroit.** La source de données annonce
  `timezone: UTC` dans un fichier commenté, au lieu d'un réglage caché dans une
  interface.

**Conséquences.**

- L'interface ne peut pas enregistrer une modification : pour expérimenter,
  « Save as » crée une copie libre, et ce qui mérite d'être gardé est reporté à
  la main dans le JSON.
- Le JSON de Grafana est verbeux : on l'édite rarement à la main, on le
  retouche dans l'interface sur une copie puis on le reporte.
- [ADR-014](#adr-014--grafana-dabord-interface-maison-différée) disait déjà
  « provisionnée par fichier — rien à cliquer » pour la source de données ; cette
  décision l'étend au tableau de bord.

**Ce qui la changerait.** Si le report manuel du JSON devenait une corvée
fréquente : un outil qui génère le JSON depuis une description plus courte
(Grafonnet, par exemple) serait alors à considérer, sans que le principe du
fichier change.

---

## ADR-021 — Une ligne sans fin de ligne n'est pas encore une ligne

**Statut :** ✅ actée · 27 décembre 2026

**Contexte.** [ADR-018](#adr-018--limporteur-saute-une-ligne-illisible-et-continue)
laissait un cas ouvert : une dernière ligne que le collecteur est en train
d'écrire, ou qu'une coupure de courant a tronquée. L'importeur l'examinait, la
trouvait illisible, et avançait son repère au-delà. Deux pertes en découlaient.
Si la ligne n'était que **en cours d'écriture**, une trame valide était sautée
pour de bon, sauf `--rejouer`. Et si l'écriture avait été **coupée**, le
collecteur relancé écrivait sa première trame à la suite du fragment, sur la
même ligne : le fragment et une trame valide devenaient une seule ligne
illisible. Un arrêt brutal coûtait deux trames, dont une valide.

**Décision.** Deux règles, une de chaque côté de l'archive.

- **Le collecteur** ouvre un fichier en ajout ; si son dernier octet n'est pas
  `\n`, il écrit d'abord un `\n`. Le fragment reste dans l'archive, seul sur sa
  ligne, tel quel — l'archive ne se réécrit jamais. Il écrit aussi chaque trame
  et son `\n` en un seul `write`, pour qu'une coupure ne les sépare pas.
- **L'importeur** n'examine pas une dernière ligne sans `\n` et laisse le repère
  avant elle : elle est peut-être en cours d'écriture. Elle sera reprise à un
  passage suivant, une fois terminée.
  - **Exception : un fichier complet.** Le collecteur choisit le fichier d'après
    le mois **UTC** de réception (`Archive::chemin`). Quand ce mois est passé
    depuis plus d'une heure (le délai laisse finir une écriture commencée à
    23 h 59 min 59 s), plus personne n'écrit dans ce fichier : sa dernière ligne
    sans `\n` est examinée comme n'importe quelle autre, donc signalée si elle
    est illisible, et le repère passe au-delà. Le mois se lit dans la clé du
    fichier (`AAAA-MM/…`) ; une clé qu'on ne sait pas lire n'est jamais tenue pour
    complète.

**Pourquoi.**

- **Une ligne sans `\n` n'est pas finie, c'est tout ce qu'on en sait.** Le
  collecteur ne termine une ligne qu'une fois la trame écrite : l'absence de `\n`
  est le seul signal fiable d'une écriture en cours, plus sûr qu'un essai
  d'analyse (un JSON valide peut manquer de son `\n`, un JSON tronqué peut
  sembler complet).
- **Le `\n` du collecteur borne les dégâts à une ligne illisible.** Sans lui,
  l'attente côté importeur ne suffirait pas : la ligne finirait par être
  terminée… par la trame suivante, collée à elle.
- **La règle du mois évite d'attendre pour rien.** Sans elle, la dernière ligne
  d'un fichier dont le collecteur est mort ne serait jamais examinée, et le
  bilan ne la signalerait jamais.

**Conséquences.**

- Dans un fichier du **mois en cours**, la dernière ligne d'un collecteur mort
  n'est ni importée ni signalée tant que le collecteur n'a pas réécrit dans ce
  fichier (le `\n` ajouté la termine alors). Si le collecteur ne revient pas
  avant la fin du mois, c'est la règle du fichier complet qui la prend en charge,
  une heure après minuit UTC. Cela vaut aussi pour une trame **valide** qui
  n'aurait manqué que de son `\n` : elle arrive alors avec ce retard, sans
  perte.
- Un nœud qui n'émet plus n'a de toute façon plus de trame à importer : le
  retard ne concerne que la toute dernière ligne de chaque fichier.
- Les horloges du collecteur et de l'importeur doivent être d'accord à l'heure
  près ; ils tournent sur la même machine ou sur des machines à l'heure NTP.
- Le fragment coupé reste dans l'archive et reste signalé à l'import comme ligne
  illisible : c'est voulu, c'est la trace de la coupure.
- Non vérifié sur le matériel réel : une vraie coupure de courant, et la
  passerelle réelle. L'arrêt brutal est simulé sur fichier.

**Ce qui la changerait.** Un écrivain qui ne termine pas ses lignes (un autre
collecteur, un export manuel) : la dernière ligne de ses fichiers resterait en
attente jusqu'à la fin du mois. Il faudrait alors un autre signal que le `\n`.

---

## ADR-022 — Un nœud muet se juge à son propre rythme

**Statut :** ✅ actée · 27 décembre 2026

**Contexte.** Un nœud qui cesse d'émettre — batterie vide, lien coupé, firmware
bloqué — ne produit aucune erreur : sa courbe s'arrête, et rien ne la distingue
d'une courbe qu'on n'a pas encore rafraîchie. [O5](/objectifs/o5-chaine-de-donnees/)
demandait comment le détecter : par un délai fixe, ou par un multiple de la
période que le nœud annoncerait.

**Ce qui existe.** Le nœud n'annonce pas de période. `11-node-mux` attend, après
chaque émission, le plus long de deux délais : un plancher de 60 s et l'attente
légale du rapport cyclique. La trame porte `node`, `seq`, `battery` et les voies,
rien d'autre. Le tableau de bord, lui, colorait l'âge de la dernière trame à
900 s et 3600 s : un délai fixe, choisi pour une période d'une minute.

**Décision.** Ni l'un ni l'autre. Un nœud est **muet** quand l'âge de sa dernière
trame dépasse **cinq fois l'intervalle qu'on lui observe** entre deux trames.
C'est la vue `v_node_status` qui le dit, avec trois états :

| État | Quand |
|---|---|
| `ok` | la dernière trame a moins de cinq intervalles |
| `muet` | elle en a plus |
| `inconnu` | le nœud a moins de cinq trames : pas de quoi juger |

L'intervalle habituel est la **médiane** des écarts entre trames consécutives,
sur les vingt dernières trames du nœud.

**Pourquoi.**

- **Pas de période annoncée.** Il faudrait que le nœud dise ce qu'il compte
  faire, et que le serveur le croie. Le
  [principe 1](/projet/principes/#1-le-nœud-mesure-et-envoie-rien-dautre)
  l'interdit : le nœud mesure et envoie. Et une annonce peut mentir — le
  rapport cyclique allonge l'attente sans que le plancher change.
- **Pas de délai fixe.** Il serait juste aujourd'hui, à une trame par minute, et
  faux à [O6](/objectifs/o6-autonomie/), quand le deep sleep espacera les
  trames d'un quart d'heure : il faudrait penser à le re-régler, dans le tableau
  de bord, pour chaque nœud qui n'a pas le même rythme.
- **L'intervalle est déjà dans les données.** `frame.received_at` le contient.
  Le calculer à la lecture est le
  [principe 3](/projet/principes/#3-on-stocke-le-brut-on-calcule-le-dérivé),
  comme pour la calibration : rien n'est stocké, rien n'est à migrer.
- **La médiane, parce que les écarts faux sont rares mais énormes.** Une trame
  perdue double un écart ; une nuit de silence en produit un de plusieurs
  heures. Une moyenne suivrait : un nœud revenu après un jour d'arrêt aurait un
  « intervalle habituel » de plus d'une heure et ne serait plus jamais muet. La
  médiane ne bouge que si la moitié des écarts de la fenêtre sont faux.
- **Cinq intervalles, parce que perdre des trames est normal en LoRa.** Une ou
  deux trames manquées ne doivent rien signaler. À cinq, il faut quatre pertes
  d'affilée pour qu'un nœud vivant passe muet, jusqu'à la trame suivante. Au taux de
  perte par défaut du simulateur (3 %), cela arrive une fois tous les deux ans à
  une trame par minute ; à 10 %, une fois par semaine. Le prix : un nœud
  réellement mort est signalé après cinq minutes aujourd'hui, une heure et quart
  à quinze minutes de période. Personne n'est réveillé par ce tableau, c'est
  sans importance.
- **Vingt trames, pour que la médiane tienne et qu'elle suive.** Dix-neuf
  écarts : il en faudrait dix de faux pour la tromper, ce qu'un lien à 30 % de
  perte ne produit que trois fois sur cent. Et vingt minutes de mémoire
  aujourd'hui, cinq heures à O6 : assez court pour suivre un changement de
  firmware.
- **Cinq trames avant de juger.** En dessous, un seul écart doublé pèse trop.
  `inconnu` dit la vérité : on ne sait pas encore.

**Conséquences.**

- `seq` n'entre pas dans le calcul. Un nœud qui redémarre repart à 0 et reste
  `ok` : seul compte le temps entre deux réceptions.
- Le panneau « Nœuds » lit la colonne `state` et la colore : vert, orange pour
  `inconnu`, rouge pour `muet`. Les seuils fixes de 900 s et 3600 s sur l'âge
  sont retirés. Le panneau part désormais de la vue et non plus des trames de la
  période affichée : un nœud muet depuis plus longtemps que la période reste à
  l'écran, en rouge, au lieu d'en disparaître.
- Les trois nombres sont dans `stack/mariadb/schema/004-vues.sql`, en tête de la
  vue. Les changer, c'est modifier ce fichier et le rejouer par `just db-vues` —
  il ne contient que des `CREATE OR REPLACE`. Le tableau de bord n'en connaît aucun.
- **Un changement de période se paie une fois.** Quand un nœud passera d'une
  minute à un quart d'heure, la médiane restera à 60 s jusqu'à ce que dix des
  dix-neuf écarts soient nouveaux : pendant deux heures et demie, il sera affiché
  muet entre deux trames. Dans l'autre sens, le seuil est seulement trop large le
  temps de dix trames.
- Un nœud déclaré qui n'a jamais émis est listé `inconnu`, sans âge. Un nœud
  retiré du service (`decommissioned_on`) n'est plus listé : son silence est
  voulu.
- L'âge inclut le retard de l'importeur, trente secondes au plus
  ([ADR-019](#adr-019--limporteur-garde-ses-deux-cadences)) : la vue juge ce qui
  est en base. Si l'importeur s'arrête, **tous** les nœuds passent muets — c'est
  le bon signal, même s'il ne dit pas lequel des deux est en panne.
- La vue s'éprouve sans Grafana : `stack/mariadb/tests/v_node_status.sql` pose
  des nœuds d'essai à une heure figée, compare, et annule tout. `just db-check`
  la joue, et la CI avec lui.
- Ce n'est pas une alerte. Il faut regarder le tableau de bord pour le voir.

**Ce qui la changerait.** Un nœud dont le rythme est irrégulier par construction
— qui n'émettrait que sur changement de valeur, par exemple : la médiane des
écarts ne décrirait plus rien, et il faudrait alors que le rythme attendu soit
déclaré côté serveur, dans le référentiel, jamais dans la trame. Ou le besoin
d'être prévenu : ce serait une alerte Grafana sur `state`, la question que pose
[O8](/objectifs/o8-exploitation/).

---

## ADR-023 — Le format de la trame s'éprouve sur l'hôte, par un fichier partagé

**Statut :** ✅ actée · 27 décembre 2026

**Contexte.** La trame que le nœud émet est composée à la main dans
`11-node-mux`, et c'est le seul format dont dépendent le collecteur, MariaDB et
Grafana. Il n'était éprouvé qu'en flashant une carte et en lisant le moniteur
série. Le test du collecteur nommé d'après `09-gateway-reception` cite une ligne
recopiée à la main : rien ne la liait au firmware.

**Décision.** La composition vit dans `firmware/include/trame.h`, sans aucune
dépendance à Arduino. `just fw-test` la compile avec le `g++` du dev shell et
l'exécute (ASan et UBSan actifs) : ni PlatformIO `native`, ni chaîne ESP, ni
paquet de plus dans le flake. La fonction n'alloue pas : elle écrit dans le
tampon de l'appelant et rend la longueur, ou -1 si la trame ne tient pas — le
garde-fou « rien n'est émis » du croquis, inchangé. Le fichier
`firmware/test-hote/trames.txt` (une trame par ligne, de une à trois valeurs)
est lu par les deux suites : l'essai hôte exige que le firmware produise ces
lignes à l'octet près, `cargo test` que le collecteur les accepte.

**Conséquences.**

- Changer le format casse l'un des deux essais tant que le fichier et l'autre
  côté ne suivent pas : la dérive se voit en CI, pas au jardin.
- `fw-check` rejoue `fw-test` avant de compiler ; la CI a en plus un job
  `firmware hôte` qui répond en une minute.
- `08-node-emission` garde son propre `snprintf` (une seule voie, tampon de
  128 octets, nom de voie unique) : il est dépassé, et le toucher n'apporterait
  rien. Il n'est donc pas couvert par ces essais.
- Les octets émis par `11-node-mux` ne changent pas ; ce qui est vérifié sur
  l'hôte n'a en revanche pas été essayé sur carte.

**Ce qui la changerait.** Un second croquis émetteur qui voudrait la même
trame (il suffirait de l'inclure), ou un format qui cesserait d'être du JSON
écrit à la main : il faudrait alors une vraie bibliothèque, et les essais
changeraient de nature.

// La trame que le nœud émet, et rien d'autre : aucune dépendance à Arduino,
// RadioLib ni à la carte. Ce fichier se compile sur l'hôte, ce qui permet de
// l'éprouver sans flasher (`just fw-test`).
//
// Le format est celui que le collecteur attend (collector/src/frame.rs). Les
// deux côtés sont liés par firmware/test-hote/trames.txt, lu par les deux
// suites d'essais.

#pragma once

#include <stddef.h>
#include <stdint.h>
#include <stdio.h>

// Une mesure telle qu'elle figure dans l'objet `sensors`.
struct Mesure {
  const char *nom;
  int valeur;
};

// Compose la trame JSON dans `tampon` (terminée par un NUL) et rend sa
// longueur, ou -1 si elle ne tient pas dans `capacite` octets, NUL compris.
// N'alloue pas. Une trame tronquée n'est jamais rendue : mieux vaut ne rien
// émettre qu'émettre du JSON coupé.
//
// Composée à la main : quelques champs ne justifient pas une bibliothèque JSON
// dans un firmware qui doit dormir.
inline int formater_trame(char *tampon, size_t capacite, const char *node_id,
                          uint32_t seq, float batterie, const Mesure *mesures,
                          int n_mesures) {
  int n = snprintf(tampon, capacite,
                   "{\"node\":\"%s\",\"seq\":%lu,\"battery\":%.2f,\"sensors\":{",
                   node_id, (unsigned long)seq, batterie);

  for (int i = 0; i < n_mesures && n > 0 && n < (int)capacite; i++) {
    n += snprintf(tampon + n, capacite - n, "%s\"%s\":%d", i ? "," : "",
                  mesures[i].nom, mesures[i].valeur);
  }
  if (n > 0 && n < (int)capacite) {
    n += snprintf(tampon + n, capacite - n, "}}");
  }

  if (n < 0 || n >= (int)capacite) return -1;
  return n;
}

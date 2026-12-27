// Essais de include/trame.h sur l'hôte : `just fw-test`.
//
// Usage : trame_test <chemin de trames.txt>

#include <stdio.h>
#include <string.h>

#include <fstream>
#include <string>
#include <vector>

#include "../include/trame.h"

static int echecs = 0;

#define VERIFIER(cond)                                              \
  do {                                                              \
    if (!(cond)) {                                                  \
      printf("ECHEC %s:%d : %s\n", __FILE__, __LINE__, #cond);      \
      echecs++;                                                     \
    }                                                               \
  } while (0)

static const Mesure TROIS[] = {
    {"soil-01", 2121}, {"soil-02", 1834}, {"soil-03", 0}};

// Ce que le croquis 11-node-mux déclare : même capacité.
static const size_t CAPACITE = 192;

static void compare(const char *nom, int n_mesures, uint32_t seq, float bat,
                    const std::string &attendu) {
  char tampon[CAPACITE];
  int n = formater_trame(tampon, sizeof(tampon), "NODE-001", seq, bat, TROIS,
                         n_mesures);
  if (n != (int)attendu.size() || attendu != tampon) {
    printf("ECHEC %s\n  attendu : %s\n  obtenu  : %s (n=%d)\n", nom,
           attendu.c_str(), n < 0 ? "(rejetee)" : tampon, n);
    echecs++;
  }
}

int main(int argc, char **argv) {
  if (argc != 2) {
    printf("usage : %s trames.txt\n", argv[0]);
    return 2;
  }

  // Le fichier partagé avec le collecteur : une trame par ligne, de 1 à 3
  // valeurs. Le test Rust lit les mêmes lignes.
  std::vector<std::string> lignes;
  std::ifstream f(argv[1]);
  for (std::string l; std::getline(f, l);) lignes.push_back(l);
  VERIFIER(lignes.size() == 3);
  if (lignes.size() == 3) {
    compare("1 valeur", 1, 48, 4.81f, lignes[0]);
    compare("2 valeurs", 2, 49, 4.81f, lignes[1]);
    compare("3 valeurs", 3, 50, 0.0f, lignes[2]);
  }

  // Longueur rendue et NUL final.
  {
    char t[CAPACITE];
    int n = formater_trame(t, sizeof(t), "NODE-001", 1, 3.7f, TROIS, 3);
    VERIFIER(n > 0 && (size_t)n == strlen(t));
  }

  // Sans mesure : un objet vide, toujours du JSON valide.
  {
    char t[CAPACITE];
    int n = formater_trame(t, sizeof(t), "N", 0, 1.0f, TROIS, 0);
    VERIFIER(n > 0);
    VERIFIER(strcmp(t, "{\"node\":\"N\",\"seq\":0,\"battery\":1.00,\"sensors\":{}}") == 0);
  }

  // seq au maximum de 32 bits.
  {
    char t[CAPACITE];
    formater_trame(t, sizeof(t), "N", 4294967295u, 1.0f, TROIS, 1);
    VERIFIER(strstr(t, "\"seq\":4294967295,") != nullptr);
  }

  // Troncature : la capacité exacte (longueur + 1 pour le NUL) passe, un octet
  // de moins est rejeté, quelle que soit la partie qui déborde.
  {
    char ok[CAPACITE];
    int n = formater_trame(ok, sizeof(ok), "NODE-001", 50, 0.0f, TROIS, 3);
    VERIFIER(n > 0);
    char t[CAPACITE];
    VERIFIER(formater_trame(t, (size_t)n + 1, "NODE-001", 50, 0.0f, TROIS, 3) == n);
    VERIFIER(strcmp(t, ok) == 0);
    for (size_t cap = 1; cap <= (size_t)n; cap++) {
      // Dans l'en-tête, dans une mesure, dans la fermeture : toutes rejetées.
      VERIFIER(formater_trame(t, cap, "NODE-001", 50, 0.0f, TROIS, 3) == -1);
    }
  }

  // Un tampon trop petit dès l'en-tête : rejeté, sans écrire hors du tampon
  // (l'ASan de `just fw-test` le verrait).
  {
    char t[16];
    VERIFIER(formater_trame(t, sizeof(t), "NODE-001", 1, 1.0f, TROIS, 1) == -1);
  }

  if (echecs) {
    printf("%d echec(s)\n", echecs);
    return 1;
  }
  printf("trame : tous les essais passent\n");
  return 0;
}

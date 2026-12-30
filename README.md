# Gestion immobilière

Assistant privé mono-utilisateur de gestion locative. Projet local, aucun locataire ni secret réel dans le dépôt.

## Démarrer en local

Avec Docker Compose (sur Mac, compatible ARM64) :

```sh
printf 'POSTGRES_PASSWORD=%s\n' "$(openssl rand -hex 32)" > .env
docker compose up --build -d
```

Ouvrir http://localhost:8080. Ne pas exposer le port sur Internet ni sur le réseau local : cette V1 fonctionne exclusivement sur loopback. La base PostgreSQL utilise un volume Docker persistant ; `docker compose down` ne le supprime pas. Éviter `down -v` hors environnement de test : cela efface les données. Ne jamais copier le `.env` ou les sauvegardes dans GitHub.

## Fonctions de ce premier incrément

- Biens, patrimoine personnel/SCI, création d'un bail et d'une échéance ; montants en centimes.
- Rapprochement manuel de virements déjà crédités, contrôles de référence, calcul des états de paiement.
- Émission idempotente et téléchargement d'une quittance PDF lorsque la totalité est rapprochée.
- Tableau de bord HTML responsive ; import bancaire réel, édition/clôture des baux, automatisation syndic, iCloud, envoi des quittances et fiscalité restent à développer. N'utiliser que des données fictives tant que les tests d'intégration et critères de sécurité n'ont pas été validés.

## Vérifier

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
```

Voir [architecture.md](docs/architecture.md) pour les choix et tests prioritaires. Pour la production cloud, prévoir authentification, TLS, sauvegardes et accès restreints ; Helm et Argo CD après validation locale, pas avant.

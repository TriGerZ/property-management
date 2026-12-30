# Architecture — assistant de gestion immobilière

## Contraintes

Application privée mono-utilisateur (Franck seul), d'abord locale, fonctionnement en français et interface responsive. Pas de comptes locataires, rôles ou multi-tenant. Un seul monolithe déployable, un PostgreSQL, pas de service tiers payant requis. Le Mac doit être allumé pour les traitements locaux ; les notifications peuvent être relevées séparément par l'assistant existant. Plus tard, la même image OCI pourra être déployée dans Kubernetes par Argo CD.

## Périmètre initial

- Biens et baux ; distinguer la gestion personnelle de la SCI. Ne pas importer de données réelles dans le dépôt.
- Échéances explicites en centimes (loyer hors charges + charges). Révisions, proratas et régularisations sont saisies et vérifiées, pas déduites d'une date arbitraire.
- Paiements : preuve d'un crédit réellement enregistré, identifiant source stable, rapprochement par bail et période ; aucune allocation ambiguë ou dupliquée. Un paiement partiel ne donne pas lieu à une quittance de loyer complète.
- Quittances : génération et export d'un PDF figé, émission idempotente ; envoi seulement après vérification des destinataires et accord. Ne pas envoyer de quittance automatiquement avant les tests dans un environnement de démonstration et la validation du flux réel.
- Documents : métadonnées et hash SHA-256 ; classement des originaux dans l'espace privé iCloud lorsqu'il est disponible. L'application ne stocke pas de mot de passe bancaire ou extranet. Les intégrations LoDaWeb et KALLIA sont conditionnées à une session authentifiée et à la disponibilité des portails ; traitement local avec possibilité d'import manuel.

## Choix techniques

- Rust stable, Axum/Tokio, couche métier en Rust pur.
- PostgreSQL 18 et SQLx ; requêtes paramétrées, contraintes et transactions ; migrations SQL versionnées. Docker Compose local. Les soldes ne sont pas stockés en virgule flottante.
- HTML serveur avec Askama, CSS, HTMX si le besoin d'interaction le justifie. Pas de framework frontend séparé.
- Configuration par environnement (secrets jamais dans le dépôt), écoute loopback par défaut. Pas d'accès LAN/Internet tant qu'authentification, contrôle d'origine et TLS ne sont pas configurés. Sauvegardes PostgreSQL et export PDF séparés.
- GitHub Actions : cargo fmt, cargo clippy, cargo test, tests PostgreSQL, build OCI. Plus tard, Helm et Argo CD, pas de cluster ni de déploiement distant maintenant.

## Cas de test prioritaires

1. Aucun paiement, paiement partiel, total exact et trop-perçu.
2. Identifiant de transaction identique rejoué : pas d'écriture ni d'envoi en double.
3. Deux biens avec montant identique : rapprochement jamais fait sur le montant seul.
4. Quittance figée : modifications ultérieures du bail ne changent pas le PDF émis.
5. Isolation des biens personnels et des biens SCI ; un import ne déplace jamais une pièce privée vers l'espace commun.
6. Import en erreur : aucun paiement ou fichier partiellement validé.

## Limites du socle actuel

Le premier incrément contient le rendu HTML, le stockage PostgreSQL, le rapprochement manuel et la génération PDF. L'import bancaire réel, la collecte syndic, le classement iCloud, le bilan fiscal et l'envoi demeurent à implémenter. Aucun accès bancaire ni envoi automatique n'est activé par ce code. Parcours de test PostgreSQL 18.7 exécuté avec des données fictives : création bien/bail/échéance, paiement partiel, doublon refusé, paiement complet, PDF stable, contrôle d’origine et rendu du tableau de bord. Le build Docker et la CI GitHub distante restent à vérifier.

# Security

Report a vulnerability privately through [GitHub's vulnerability reporting form](https://github.com/TriGerZ/property-management/security/advisories/new). Include the affected revision, expected and observed behavior, and the impact. Use a minimal fictional example. Do not post details in a public issue or PR, or attach credentials, tenant documents, database dumps or raw logs containing personal information.

This is a single-user, loopback-only application. Keep real documents, exports and backups outside the checkout and Docker build context. Keep the local `.env` private; ignore rules do not protect already tracked files or remove Git history. If a credential was exposed, revoke or rotate it first, then report privately without including its value.

See [backup and recovery](docs/backup-restore.md) before entering real data.

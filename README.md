# GED Aide à Domicile

GED documents clients et salariés (aide à domicile)

App fine générée par **INITIALISE v2** — socle POULIDOR `2.38.0`.

- API : `http://localhost:46903` (backend Rust, CRUD `/api/items`)
- Front : `http://localhost:46956` (React + @poulidor/hub-socle)

## Démarrage

```bash
cd frontend && npm install && npm run build && cd ..
printf 'APP_VERSION=0.1.0\n' > .env && python3 scripts/update_env.py
docker compose build && docker compose up -d
curl http://localhost:46903/api/health
```

Référence du pattern : `HUBsocle/docs/REFERENCE-APP-FINE.md`.

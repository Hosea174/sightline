# Shared Discover catalog

Production API: `https://sightline.eclipticcreative.com`.

- Dokploy project **Sightline**, production → **Catalog**.
- Source deployed to `/etc/dokploy/operations/sightline/app`; persistent catalog, retirement history,
  previews and refresh status live in `/opt/sightline/data`.
- The server refreshes sources hourly, then caches preview images. Source errors
  are recorded in `refresh-status.json`; a failed source never empties the catalog.
- New sites are industry-tagged on the VPS with Groq, using the same deduplicated
  `AI_API_KEY` / `AI_API_KEY_N` pool and sticky-key rotation as the CRM bridge.
  Rate-limited keys cool down according to Groq headers; pending sites retry on
  subsequent refreshes. Keys never enter desktop builds. Cooldowns and the queue
  persist across restarts in `industry-state.json`; see `industry-status.json`.
  Existing rows are not bulk reclassified. Metadata-only classifications may be
  null when evidence is insufficient. Tags use the app's existing industry taxonomy.
- Only the server scrapes sources. Clients POST their known row hashes to
  `/v1/sync`, receive changed rows and the authoritative ordered ID list, and
  atomically replace their local catalog. Missing IDs are removals, not merges.
- Unchanged previews stay on disk. Offline clients retain their last good catalog.
  Personal hidden/visited state and saved library items are not changed.
- Websites a user adds in the app are stored on their machine in `discover-user-sites.json`,
  separate from the shared catalog, so syncs and updates never remove them. Older manual
  entries are moved there on first sync.
- Catalogs restored from backups cannot override an already-synced catalog.

## Curate

`GET /v1/catalog` returns the current shared catalog. Edit that array and
`PUT /v1/catalog` with `Authorization: Bearer <CATALOG_ADMIN_TOKEN>`.
The token is stored only on the VPS in `/etc/dokploy/operations/sightline/admin.env`, never in
desktop builds. PUT requires a nonempty, valid, duplicate-free catalog.
Removed URLs become persistent retirements so scheduled scraping cannot add
them back. Explicitly including a retired URL in a later PUT restores it.
Back up the whole data directory, including `discover-bundled-keys.json`.

The desktop "Add website" command saves to the user's own file, not to this catalog.

## Deploy changes

Upload `server/`, the three discovery scripts (`refresh-discover.py`,
`discover-css-awards.py`, `cache-discover-images.py`), `sync-discover.py`, and
`public/study-sites.json` and `src/logic.ts` to `/etc/dokploy/operations/sightline/app`, then redeploy **Catalog**
in Dokploy. Use `server/compose.yml` as the raw Compose definition.
The bundled JSON seeds an empty server volume only; it never overwrites
production curation during redeployment.

There is deliberately no unauthenticated write or client-triggered scrape.
Keep the admin token private. Preview files are retained when a listing is
removed so existing references and saved material are not broken.

Tests: `python test-discover-sync.py` and `python test-discover-industries.py`.

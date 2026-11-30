#!/usr/bin/env node
// Smoke de lib/aiLive.js — filet de régression SANS runner de tests (node ESM
// natif, contrainte « pas de vitest » du plan 2026-11-30-ia-en-direct, reco
// revue finale). Exercice les cas Review Focus : deadline dépassée, doc typé
// manuellement (metadata non vide → finalisé), metadata null, doc non
// visible, fusion immuable de registerUploaded, prune (stabilité + retrait).
// Run : node scripts/smoke-ailive.mjs
import assert from 'node:assert/strict'
import {
  AI_POLL_INTERVAL_MS,
  AI_WATCH_MS,
  aiPhase,
  computeProcessing,
  pruneWatched,
  registerUploaded,
} from '../src/lib/aiLive.js'

const NOW = 1_000_000
const DL = NOW + AI_WATCH_MS

// aiPhase — basique
assert.equal(aiPhase({ type_id: null }, DL, NOW), 'extract')
assert.equal(aiPhase({ type_id: 't', aiMetaSuggested: false, metadata: null }, DL, NOW), 'meta')
assert.equal(aiPhase({ type_id: 't', aiMetaSuggested: true }, DL, NOW), null)
assert.equal(aiPhase({ type_id: 't', metadata: { k: 'v' } }, DL, NOW), null, 'metadata non vide = finalisé (doc typé manuellement)')
assert.equal(aiPhase({ type_id: null }, DL, DL), null, 'deadline atteinte = repos')
assert.equal(aiPhase(null, DL, NOW), null)
assert.equal(aiPhase({ type_id: null }, undefined, NOW), null)

// metadata non-objet / array → pas un signal de fin
assert.equal(aiPhase({ type_id: 't', metadata: [] }, DL, NOW), 'meta')
assert.equal(aiPhase({ type_id: 't', metadata: 'x' }, DL, NOW), 'meta')

// computeProcessing — ids surveillés présents uniquement, phases déduites
const watched = new Map([['a', DL], ['b', DL], ['gone', DL]])
const docs = [
  { id: 'a', type_id: null },
  { id: 'b', type_id: 't', aiMetaSuggested: true },
]
const proc = computeProcessing(docs, watched, NOW)
assert.equal(proc.size, 1, "les ids finalisés/hors page n'apparaissent pas")
assert.equal(proc.get('a'), 'extract')
assert.equal(computeProcessing(docs, new Map(), NOW).size, 0)

// registerUploaded — fusion immuable + deadline
const prev = new Map([['old', DL]])
const now = NOW + 10
const merged = registerUploaded([{ id: 'new' }, null, {}], now, prev)
assert.equal(merged.size, 2)
assert.equal(merged.get('new'), now + AI_WATCH_MS)
assert.equal(merged.get('old'), DL)
assert.equal(prev.size, 1, 'prevMap non muté')

// pruneWatched — stabilité référentielle si rien à retirer
const stable = new Map([['a', DL]])
assert.equal(pruneWatched(stable, [{ id: 'a', type_id: null }], NOW), stable, 'rien à retirer → même instance')
// retiré : finalisé + expiré + non visible
const pruned = pruneWatched(watched, docs, DL)
assert.equal(pruned.size, 0, 'finalisés (b), deadline atteinte (tous), non visible (gone) retirés')

// constantes du design
assert.equal(AI_POLL_INTERVAL_MS, 2000)
assert.equal(AI_WATCH_MS, 5 * 60 * 1000)

console.log('smoke-ailive: 100% assertions OK')

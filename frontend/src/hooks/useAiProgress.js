import { useEffect, useRef } from 'react'
import { useQueryClient } from '@tanstack/react-query'
import { useApiQuery } from '@poulidor/hub-socle'

// Ticker « IA en direct » GLOBAL (design 2026-12-01-ai-ticker) : sonde
// GET /api/documents/ai-progress (3 scalaires : jobs en vol +
// MAX(updated_at) de jobs/documents) à cadence ADAPTATIVE —
// - 1 000 ms tant qu'un job est en vol ou qu'un dépôt de session est
//   surveillé (fini en 1 s → affiché en ~1,3 s) ;
// - 3 000 ms au repos (quelques octets) ;
// - pause automatique onglet masqué (TanStack, défaut).
//
// Quand la signature (`in_flight|last_job_change|jobs_at_max|
// last_doc_change|docs_at_max`) change, invalide ['documents'] +
// ['document'] : liste, recherche et détails se re-rendent seuls — SANS
// rechargement, quelle que soit l'origine du changement (pipeline IA,
// édition humaine, autre utilisateur). Les comptes `*_at_max` (lignes
// partageant le timestamp max) rendent la signature robuste aux écritures
// distinctes dans la même microseconde (minor #4, 2026-12-01). React ne peut pas être « poussé » sans canal serveur
// (SSE écarté en design) : ce hook EST le mécanisme de mise à jour.
//
// Pas de boucle : la signature est mémorisée dans un ref et comparée
// strictement — une seule invalidation par changement réel ; le refetch
// des queries invalidées ne modifie jamais la réponse du ticker
// (queryKey distinct).
//
// Signal de fin de job (design 2026-12-01-ia-live-badge) : `idsKey` = ids
// surveillés par la vue (« IA en direct »), triés et joints par des
// virgules — vide = aucun. Il fait partie de la queryKey (chaque set a sa
// réponse) et part en `?ids=` : la réponse porte `active` (ids ayant un
// job IA en vol) que la vue convertit en Set pour `lib/aiLive`. Tant que
// le tick de ce set n'est pas arrivé, `data` est undefined : la vue
// suppose alors les ids actifs (badge immédiat), la vérité arrive au tick.
export function useAiProgress({ idsKey = '' } = {}) {
  const queryClient = useQueryClient()
  const lastSignature = useRef(null)
  const hasWatched = idsKey !== ''

  const ticker = useApiQuery({
    queryKey: ['ai-progress', idsKey],
    endpoint: '/api/documents/ai-progress',
    params: hasWatched ? { ids: idsKey } : undefined,
    auth: true,
    refetchInterval: (query) =>
      query.state.data?.in_flight > 0 || hasWatched ? 1000 : 3000,
  })

  useEffect(() => {
    const data = ticker.data
    if (!data) return
    const signature =
      typeof data.in_flight === 'number'
        ? `${data.in_flight}|${data.last_job_change}|${data.jobs_at_max ?? 0}|${data.last_doc_change}|${data.docs_at_max ?? 0}`
        : ''
    // Premier rendu : les queries viennent de charger — mémoriser SANS
    // invalider (sinon tempête de refetch au montage).
    if (lastSignature.current === null) {
      lastSignature.current = signature
      return
    }
    if (lastSignature.current === signature) return
    lastSignature.current = signature
    queryClient.invalidateQueries({ queryKey: ['documents'] })
    queryClient.invalidateQueries({ queryKey: ['document'] })
  }, [ticker.data, queryClient])

  return ticker
}

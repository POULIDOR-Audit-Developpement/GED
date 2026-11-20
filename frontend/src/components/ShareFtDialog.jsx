import { useState } from 'react'
import { RefreshCw, Send } from 'lucide-react'
import { useQueryClient } from '@tanstack/react-query'
import { useApiMutation, useApiQuery } from '@poulidor/hub-socle'
import { formatDateTime } from '../lib/format.js'

// Partage d'un document via FileTransfert (Task 12, spec §6/§7).
//
// 1. Choix de la destination : GET /api/ft/flux (proxy manager, réponse FT
//    passée telle quelle — flux shape {id, name, enabled, ...}).
// 2. Envoi : POST /api/documents/{id}/share-ft {flux_id, destination_label}
//    → 201 {share_id, transfer_id, status: "queued"}.
// 3. Suivi : status + historique ft_shares du document — bouton
//    « Rafraîchir » UNIQUEMENT (AUCUN polling permanent, spec §7/§8).
// 4. 503 « FileTransfert injoignable » : message clair, document intact.
export default function ShareFtDialog({ doc, onClose }) {
  const queryClient = useQueryClient()
  const [fluxId, setFluxId] = useState('')
  const [shareResult, setShareResult] = useState(null)

  // Flux disponibles (manager) — 503 : « FileTransfert injoignable ».
  const fluxQuery = useApiQuery({
    queryKey: ['ft-flux'],
    endpoint: '/api/ft/flux',
    auth: true,
  })
  const fluxes = (Array.isArray(fluxQuery.data) ? fluxQuery.data : []).filter(
    (flux) => flux.enabled !== false,
  )

  // Historique des envois du document (rafraîchi à la demande).
  const sharesQuery = useApiQuery({
    queryKey: ['ft-shares', doc.id],
    endpoint: '/api/ft-shares',
    params: { document_id: doc.id },
    auth: true,
  })
  const shares = Array.isArray(sharesQuery.data) ? sharesQuery.data : []

  const share = useApiMutation({
    endpoint: `/api/documents/${doc.id}/share-ft`,
    method: 'POST',
    invalidateKeys: [['ft-shares']],
    mutationOptions: { onSuccess: (result) => setShareResult(result) },
  })

  const refreshHistory = () => {
    queryClient.invalidateQueries({ queryKey: ['ft-shares', doc.id] })
  }

  const submit = (event) => {
    event.preventDefault()
    const selected = fluxes.find((flux) => String(flux.id) === fluxId)
    if (!selected) return
    share.mutate({
      flux_id: String(selected.id),
      destination_label: selected.name,
    })
  }

  const isUnavailable = (error) =>
    Boolean(error) && /FileTransfert injoignable/i.test(error.message || '')

  return (
    <div className="hub-modal-backdrop" onClick={share.isPending ? undefined : onClose}>
      <div
        className="hub-modal"
        role="dialog"
        aria-modal="true"
        aria-label="Envoyer via FileTransfert"
        onClick={(event) => event.stopPropagation()}
      >
        <div className="hub-modal-header">
          <h2 className="hub-modal-title">Envoyer « {doc.titre} » via FileTransfert</h2>
        </div>
        <div className="hub-modal-body">
          {(isUnavailable(fluxQuery.error) || isUnavailable(share.error)) && (
            <div className="hub-alert hub-alert-danger" role="alert" style={{ marginBottom: 'var(--hub-space-3)' }}>
              FileTransfert est injoignable. Vérifiez que le service tourne, que le flux
              (ex. « ged-share ») existe côté FileTransfert, puis réessayez — le document
              n'a pas été modifié.
            </div>
          )}
          {fluxQuery.error && !isUnavailable(fluxQuery.error) && (
            <div className="hub-alert hub-alert-danger" role="alert" style={{ marginBottom: 'var(--hub-space-3)' }}>
              Impossible de charger les destinations : {fluxQuery.error.message}
            </div>
          )}
          {share.error && !isUnavailable(share.error) && (
            <div className="hub-alert hub-alert-danger" role="alert" style={{ marginBottom: 'var(--hub-space-3)' }}>
              Envoi impossible : {share.error.message}
            </div>
          )}
          {shareResult && (
            <div className="hub-alert hub-alert-success" role="status" style={{ marginBottom: 'var(--hub-space-3)' }}>
              Envoi enregistré — statut « {shareResult.status} »
              {shareResult.transfer_id ? ` (transfer ${shareResult.transfer_id})` : ''}. Utilisez
              « Rafraîchir » pour consulter l'état sans quitter la boîte.
            </div>
          )}

          <form onSubmit={submit}>
            <label className="hub-field">
              <span className="hub-label">Destination (flux FileTransfert)</span>
              {fluxQuery.isLoading ? (
                <p style={{ color: 'var(--hub-color-muted)', margin: 0 }}>Chargement des flux…</p>
              ) : fluxes.length === 0 ? (
                <p style={{ color: 'var(--hub-color-muted)', margin: 0 }}>
                  Aucun flux disponible — créez le flux « ged-share » côté FileTransfert (admin),
                  puis rouvrez cette boîte.
                </p>
              ) : (
                <select
                  className="hub-select"
                  value={fluxId}
                  onChange={(event) => setFluxId(event.target.value)}
                >
                  <option value="">Choisir une destination…</option>
                  {fluxes.map((flux) => (
                    <option key={String(flux.id)} value={String(flux.id)}>
                      {flux.name || `Flux ${flux.id}`}
                    </option>
                  ))}
                </select>
              )}
            </label>
            <div style={{ display: 'flex', justifyContent: 'flex-end', marginBottom: 'var(--hub-space-3)' }}>
              <button
                type="submit"
                className="hub-button"
                disabled={!fluxId || share.isPending || fluxes.length === 0}
              >
                <span style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--hub-space-2)' }}>
                  <Send size={14} /> {share.isPending ? 'Envoi…' : 'Envoyer'}
                </span>
              </button>
            </div>
          </form>

          <div>
            <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', marginBottom: 'var(--hub-space-2)' }}>
              <p className="hub-stat-card-label" style={{ margin: 0 }}>Historique des envois</p>
              <button
                type="button"
                className="hub-button hub-button-secondary hub-button--sm"
                onClick={refreshHistory}
                title="Recharger l'historique (pas de suivi automatique)"
              >
                <span style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--hub-space-2)' }}>
                  <RefreshCw size={14} /> Rafraîchir
                </span>
              </button>
            </div>
            {shares.length === 0 ? (
              <p style={{ color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
                Aucun envoi enregistré pour ce document.
              </p>
            ) : (
              <div style={{ overflowX: 'auto' }}>
                <table className="hub-table hub-table--compact">
                  <thead>
                    <tr>
                      <th>Destination</th>
                      <th>Statut</th>
                      <th>Transfer</th>
                      <th>Le</th>
                      <th>Par</th>
                    </tr>
                  </thead>
                  <tbody>
                    {shares.map((row) => (
                      <tr key={row.id}>
                        <td>{row.destination_label || '—'}</td>
                        <td>
                          <span className="hub-badge hub-badge--pill">{row.status}</span>
                        </td>
                        <td style={{ fontFamily: 'var(--hub-font-mono)', fontSize: 'var(--hub-font-size-xs)' }}>
                          {row.transfer_id || '—'}
                        </td>
                        <td>{formatDateTime(row.created_at)}</td>
                        <td>{row.shared_by}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </div>
        </div>
        <div className="hub-modal-footer">
          <button type="button" className="hub-button hub-button-secondary" onClick={onClose} disabled={share.isPending}>
            Fermer
          </button>
        </div>
      </div>
    </div>
  )
}

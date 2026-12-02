// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

// Admin « Personnes » (design 2026-12-02-ged-identites-locales, Task 7) —
// gestion des identités locales clients/salariés, miroir de l'onglet
// Habilitations (AdminView) : recherche lookup debouncée (300 ms, min
// 2 caractères — le backend 422 en dessous, miroir PersonSearchField),
// toggle « Afficher les inactives », tableau hub-table (nom/prénom, badge
// kind, dossier_ref, toggle actif via ConfirmDialog, activer, éditer,
// supprimer via ConfirmDialog).
//
// Contrats (backend stable, routes/persons.rs) :
// - lookup → fiches ACTIVES par défaut ; le toggle « Afficher les
//   inactives » demande `actif=false` (inactives UNIQUEMENT — follow-ups
//   reviews 02/12, liste de réactivation). Le lookup ne renvoie PAS de clé
//   `actif` (clés épinglées) : l'état des lignes suit le toggle. Désactiver
//   (ConfirmDialog préalable) retire la fiche de la liste et des
//   recherches ; réactiver (bouton Activer) est DIRECT — pas de
//   ConfirmDialog (décision v0.24 : seule la désactivation est confirmée) ;
// - PUT = remplacement complet {kind, nom, prenom, dossierRef?, notes?,
//   actif?} : `notes` n'est PAS exposé par le lookup (clés épinglées) —
//   avant d'éditer ou de désactiver, la fiche complète est rechargée
//   (GET /api/persons/{id}, notes incluses pour les appelants ≥ seuil
//   crud — les seuls qui éditent ici) et le PUT RETRANSCrit les notes :
//   sans ce rechargement, toute écriture depuis l'admin remettait notes
//   à NULL en silence (fix perte de notes, arbitrage controller G2) ;
// - DELETE → 204, ou 409 si des documents sont rattachés : le `detail`
//   serveur (« Impossible : N document(s) rattaché(s) à cette personne »)
//   est affiché tel quel dans le banner (formatApiError du socle).
//
// Invalidation croisée (spec §5.4) : ['persons'] (cette vue) +
// ['persons-lookup'] (caches des champs de recherche upload/édition) +
// ['person'] (détail éventuellement en cache de la fiche, wave finale M4) +
// ['documents'] / ['document'] — un renommage propage le snapshot
// ext_nom/ext_prenom aux documents rattachés (serveur) : listes, détail
// et panneau métadonnées suivent sans rechargement.
import { useEffect, useRef, useState } from 'react'
import { Pencil, Search, Trash2 } from 'lucide-react'
import { useApiMutation, useApiQuery, useAuth } from '@poulidor/hub-socle'
import ConfirmDialog from './ConfirmDialog.jsx'

const KIND_LABELS = { client: 'Client', salarie: 'Salarié' }
// Cap silencieux du lookup (1..50, défaut 15) : demander le max — l'admin
// cherche précisément (min 2 caractères), 50 lignes couvrent le besoin v1.
const LOOKUP_LIMIT = 50

// Dialogue d'édition (miroir TypeForm/DocumentEditDialog) — nom, prénom,
// référence dossier ; le kind reste affiché (badge) mais non éditable v1
// (le renommage seul est propagé aux documents). dossier_ref vide = remise
// à NULL (omission de la clé → None serveur).
function PersonEditForm({ person, onClose }) {
  const [nom, setNom] = useState(person.nom ?? '')
  const [prenom, setPrenom] = useState(person.prenom ?? '')
  const [dossierRef, setDossierRef] = useState(person.dossierRef ?? '')

  const updatePerson = useApiMutation({
    endpoint: ({ id, body }) => `/api/persons/${id}`,
    method: 'PUT',
    // ['person'] (M4) : le cache détail ['person', extId] de la FICHE suit
    // sans rechargement — miroir PersonFiche.
    invalidateKeys: [['person'], ['persons'], ['persons-lookup'], ['documents'], ['document']],
    mutationOptions: { onSuccess: onClose },
  })

  const submit = (event) => {
    event.preventDefault()
    if (!nom.trim() || !prenom.trim() || updatePerson.isPending) return
    updatePerson.mutate({
      id: person.extId,
      body: {
        kind: person.kind,
        nom: nom.trim(),
        prenom: prenom.trim(),
        // Chaîne vide → clé omise → remise à NULL côté serveur.
        dossierRef: dossierRef.trim() || undefined,
        // Remplacement complet : `notes` (chargée via GET /api/persons/{id}
        // avant l'ouverture du dialog, voir loadFullPerson) est
        // RETRANSMISE telle quelle — l'omettre la remettrait à NULL.
        notes: person.notes ?? undefined,
      },
    })
  }

  return (
    <div className="hub-modal-backdrop" onClick={updatePerson.isPending ? undefined : onClose}>
      <div
        className="hub-modal hub-modal--sm"
        role="dialog"
        aria-modal="true"
        aria-label="Modifier la personne"
        onClick={(event) => event.stopPropagation()}
      >
        <div className="hub-modal-header">
          <h2 className="hub-modal-title">Modifier « {[person.nom, person.prenom].filter(Boolean).join(' ')} »</h2>
        </div>
        {/* Entrée = soumission native (review) : les champs vivent dans un
            <form>. ≥ 2 champs texte → l'Entrée seule ne soumet pas sans
            bouton submit ; le bouton Enregistrer reste dans le footer HORS
            form — layout flex hub-modal préservé (body/footer enfants
            directs) — et y est associé via l'attribut `form` (id unique :
            miroir PersonFiche, jamais deux dialogs montés en même temps). */}
        <div className="hub-modal-body">
          <form id="person-edit-form-admin" onSubmit={submit}>
            {updatePerson.error && (
              <div className="hub-alert hub-alert-danger" role="alert" style={{ marginBottom: 'var(--hub-space-3)' }}>
                {updatePerson.error.message}
              </div>
            )}
            <label className="hub-field">
              <span className="hub-label">Nom *</span>
              <input className="hub-input" value={nom} onChange={(event) => setNom(event.target.value)} autoFocus />
            </label>
            <label className="hub-field">
              <span className="hub-label">Prénom *</span>
              <input className="hub-input" value={prenom} onChange={(event) => setPrenom(event.target.value)} />
            </label>
            <label className="hub-field">
              <span className="hub-label">Référence dossier (optionnel)</span>
              <input
                className="hub-input"
                value={dossierRef}
                onChange={(event) => setDossierRef(event.target.value)}
                placeholder="Désambiguïsation des homonymes"
              />
              <span className="text-muted text-xs">
                Propagée aux documents rattachés (snapshot nom/prénom) et à la recherche Meili.
              </span>
            </label>
          </form>
        </div>
        <div className="hub-modal-footer">
          <button type="button" className="hub-button hub-button-secondary" onClick={onClose} disabled={updatePerson.isPending}>
            Annuler
          </button>
          <button
            type="submit"
            form="person-edit-form-admin"
            className="hub-button"
            disabled={updatePerson.isPending || !nom.trim() || !prenom.trim()}
          >
            {updatePerson.isPending ? 'Enregistrement…' : 'Enregistrer'}
          </button>
        </div>
      </div>
    </div>
  )
}

export default function PersonsAdmin() {
  const [qInput, setQInput] = useState('')
  // Toggle « Afficher les inactives » (follow-ups reviews 02/12) : coché →
  // lookup `actif=false` (inactives UNIQUEMENT — voie de réactivation).
  // Clé de cache différenciée (actives/inactives ne se mélangent jamais) ;
  // les invalidations ['persons'] préfixe couvrent les deux.
  const [showInactive, setShowInactive] = useState(false)
  // Anti-rebond 300 ms — miroir PersonSearchField (min 2 caractères : 422
  // serveur en dessous, inutile de solliciter l'API).
  const [debouncedQ, setDebouncedQ] = useState('')
  useEffect(() => {
    const timer = setTimeout(() => setDebouncedQ(qInput.trim()), 300)
    return () => clearTimeout(timer)
  }, [qInput])

  const queryable = debouncedQ.length >= 2
  const personsQuery = useApiQuery({
    queryKey: ['persons', debouncedQ, showInactive ? 'inactives' : 'actives'],
    endpoint: '/api/persons/lookup',
    // useApiQuery (socle) omet les params undefined → actif absent = défaut
    // serveur (actives) ; `false` = inactives uniquement.
    params: { q: debouncedQ, limit: LOOKUP_LIMIT, actif: showInactive ? false : undefined },
    auth: true,
    enabled: queryable,
  })
  const persons = Array.isArray(personsQuery.data?.results) ? personsQuery.data.results : []

  // Désactivation (toggle) : PUT complet actif=false — mêmes invalidations
  // que l'édition (la fiche disparaît du lookup et des recherches) + ['person']
  // pour le cache détail de la fiche (M4).
  const deactivatePerson = useApiMutation({
    endpoint: ({ id, body }) => `/api/persons/${id}`,
    method: 'PUT',
    invalidateKeys: [['person'], ['persons'], ['persons-lookup'], ['documents'], ['document']],
  })
  // Réactivation (bouton Activer, follow-ups reviews 02/12) : PUT complet
  // actif=true — DIRECTE (pas de ConfirmDialog, décision v0.24). ['person']
  // en plus : une fiche consultée en détail (PersonFiche, cache ['person',
  // id]) rafraîchit son badge Active/Inactive immédiatement.
  const reactivatePerson = useApiMutation({
    endpoint: ({ id, body }) => `/api/persons/${id}`,
    method: 'PUT',
    invalidateKeys: [['person'], ['persons'], ['persons-lookup'], ['documents'], ['document']],
  })
  // Suppression dure : 409 serveur si des documents sont rattachés — le
  // `detail` est affiché tel quel (banner ci-dessous). ['person'] (M4) :
  // une fiche supprimée invalide le détail éventuellement en cache.
  const deletePerson = useApiMutation({
    endpoint: ({ id }) => `/api/persons/${id}`,
    method: 'DELETE',
    invalidateKeys: [['person'], ['persons'], ['persons-lookup'], ['documents'], ['document']],
  })

  const [editing, setEditing] = useState(null)
  const [toDelete, setToDelete] = useState(null)
  // Désactivation : confirmation préalable — réversible depuis le toggle
  // « Afficher les inactives » (bouton Activer) mais on ne décoche pas à
  // l'aveugle (seule la désactivation est confirmée, décision v0.24).
  const [toDeactivate, setToDeactivate] = useState(null)

  // Pending PAR LIGNE (review) : id de la ligne en cours d'opération —
  // éditer/désactiver/activer/supprimer ne gèlent que LEUR ligne (les
  // isPending globaux des mutations gelaient le tableau entier). Le PUT
  // `actif=true` ne part que sur la ligne cliquée (id dans l'URL du PUT) ;
  // clearBusy ne retire que SON id : deux lignes en opération concurrente
  // ne s'effacent pas mutuellement (un onSettled tardif d'une ligne ne
  // déverrouille pas l'autre).
  const [busyId, setBusyId] = useState(null)
  const clearBusy = (id) => setBusyId((current) => (current === id ? null : current))

  // Fix perte de notes (arbitrage controller G2) : le lookup n'expose PAS
  // `notes` et le PUT est un remplacement complet — avant d'ouvrir
  // l'édition, de désactiver ou de réactiver, recharger la fiche complète
  // (gate seuil `persons_lookup`, notes incluses pour les appelants ≥ seuil
  // crud — les seuls qui écrivent ici). Échec → banner en section (le front
  // ne devine pas les notes : pas d'écriture sans payload complet).
  const { authFetch } = useAuth()
  const [loadError, setLoadError] = useState(null)
  const [loadingFull, setLoadingFull] = useState(false)
  // Annulation pendant le rechargement (review round 2) : onConfirm est
  // async (fetch des notes AVANT le PUT) — une fermeture du dialog pendant
  // ce fetch ne doit PAS laisser partir le PUT (une désactivation non
  // voulue, même réversible via le toggle, ne part jamais sans validation).
  // Ref synchronisée au set/close = guard
  // post-await ; la fermeture est en plus BLOQUÉE pendant le chargement :
  // ConfirmDialog ne disabled que son bouton Confirmer — backdrop, croix
  // et Annuler passent tous par onClose (pattern PersonEditForm : backdrop
  // inerte pendant pending).
  const toDeactivateRef = useRef(null)
  const openDeactivate = (row) => {
    toDeactivateRef.current = row
    setToDeactivate(row)
  }
  const closeDeactivate = () => {
    toDeactivateRef.current = null
    setToDeactivate(null)
  }
  const closeDeactivateGuarded = () => {
    if (loadingFull) return
    closeDeactivate()
  }
  const loadFullPerson = async (row) => {
    setLoadError(null)
    setLoadingFull(true)
    try {
      const response = await authFetch(`/api/persons/${row.extId}`)
      const body = await response.json().catch(() => ({}))
      if (!response.ok) throw new Error(body?.detail || `Erreur ${response.status}`)
      return body
    } catch (error) {
      setLoadError(error)
      return null
    } finally {
      setLoadingFull(false)
    }
  }

  // Édition : rechargement AVANT d'ouvrir le dialog (fix perte de notes) —
  // le formulaire part de la fiche complète. La fiche répond `id` (clés
  // épinglées du détail) — normalisé en `extId` pour le PUT du formulaire.
  // busyId gèle la ligne pendant le fetch (pending par ligne).
  const openEdit = async (row) => {
    setBusyId(row.extId)
    const full = await loadFullPerson(row)
    clearBusy(row.extId)
    if (full) setEditing({ ...full, extId: full.id ?? row.extId })
  }

  // Réactivation DIRECTE (pas de ConfirmDialog — décision v0.24) : MÊME
  // mécanisme que l'édition/désactivation — rechargement GET /{id} AVANT
  // le PUT (payload complet, notes retranscrites : sans lui la réactivation
  // remettrait notes à NULL en silence, fix perte de notes). Échec du
  // rechargement → banner en section, JAMAIS de PUT sans payload complet.
  const openReactivate = async (row) => {
    setBusyId(row.extId)
    const full = await loadFullPerson(row)
    if (!full) {
      clearBusy(row.extId)
      return
    }
    reactivatePerson.mutate(
      {
        id: full.id ?? row.extId,
        body: {
          kind: full.kind ?? row.kind,
          nom: full.nom ?? row.nom,
          prenom: full.prenom ?? row.prenom,
          dossierRef: (full.dossierRef ?? row.dossierRef) || undefined,
          actif: true,
          notes: full.notes ?? undefined,
        },
      },
      { onSettled: () => clearBusy(row.extId) },
    )
  }

  return (
    <section className="hub-panel hub-panel--padded">
      <div className="hub-toolbar">
        <span style={{ color: 'var(--hub-color-muted)' }}>
          {`Identités clients/salariés de la GED — recherche parmi les fiches ${
            showInactive ? 'actives et inactives' : 'actives'
          } (${LOOKUP_LIMIT} premiers résultats).`}
        </span>
      </div>

      <div
        style={{
          display: 'flex',
          alignItems: 'center',
          gap: 'var(--hub-space-4)',
          flexWrap: 'wrap',
          marginBottom: 'var(--hub-space-3)',
        }}
      >
        <div className="hub-search-input-wrapper" style={{ maxWidth: 420, flex: 1, minWidth: 260 }}>
          <span className="hub-search-input-icon" aria-hidden="true">
            <Search size={16} className="hub-icon" />
          </span>
          <input
            className="hub-input hub-search-input"
            value={qInput}
            onChange={(event) => setQInput(event.target.value)}
            placeholder="Nom, prénom, référence dossier…"
            aria-label="Rechercher une personne"
          />
        </div>
        {/* Toggle « Afficher les inactives » (follow-ups reviews 02/12) :
            coché → lookup actif=false (inactives uniquement) — la liste des
            inactives est la voie de réactivation (bouton Activer). Miroir
            hub-switch du tableau. */}
        <label className="hub-switch">
          <input
            type="checkbox"
            checked={showInactive}
            onChange={(event) => setShowInactive(event.target.checked)}
            aria-label="Afficher aussi les fiches inactives (liste de réactivation)"
          />
          <span className="text-muted text-xs">Afficher les inactives</span>
        </label>
      </div>

      {!queryable && (
        <p style={{ margin: 0, color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
          Tapez au moins 2 caractères pour lister les personnes (les fiches créées depuis le dépôt
          ou la carte suggestion apparaissent ici).
        </p>
      )}

      {queryable && personsQuery.error && (
        <div className="hub-alert hub-alert-danger" role="alert">
          Impossible de charger les personnes : {personsQuery.error.message}
        </div>
      )}

      {(loadError || deactivatePerson.error || deletePerson.error || reactivatePerson.error) && (
        <div className="hub-alert hub-alert-danger" role="alert">
          {(loadError ?? deactivatePerson.error ?? deletePerson.error ?? reactivatePerson.error)
            .message}
        </div>
      )}

      {queryable && personsQuery.isLoading && (
        <p style={{ color: 'var(--hub-color-muted)' }}>Recherche…</p>
      )}

      {queryable && !personsQuery.isLoading && !personsQuery.error && persons.length === 0 && (
        <p style={{ color: 'var(--hub-color-muted)' }}>
          {showInactive
            ? `Aucune fiche (active ou inactive) pour « ${debouncedQ} ».`
            : `Aucune fiche active pour « ${debouncedQ} » — créez-en une depuis le dépôt de documents (champ « Identité liée »).`}
        </p>
      )}

      {persons.length > 0 && (
        <div style={{ overflowX: 'auto' }}>
          <table className="hub-table hub-table--compact">
            <thead>
              <tr>
                <th>Personne</th>
                <th>Type</th>
                <th>Référence dossier</th>
                <th>Active</th>
                <th>Actions</th>
              </tr>
            </thead>
            <tbody>
              {persons.map((person) => (
                <tr key={person.extId}>
                  <td style={{ fontWeight: 'var(--hub-font-weight-medium)' }}>
                    {[person.nom, person.prenom].filter(Boolean).join(' ')}
                  </td>
                  <td>
                    <span
                      className={
                        showInactive
                          ? 'hub-badge hub-badge--pill ged-badge-muted'
                          : 'hub-badge hub-badge--pill'
                      }
                    >
                      {KIND_LABELS[person.kind] ?? person.kind}
                    </span>
                  </td>
                  <td>{person.dossierRef || <span style={{ color: 'var(--hub-color-muted)' }}>—</span>}</td>
                  <td>
                    {/* Actif : toggle de désactivation (confirmation
                        préalable — la fiche disparaît ensuite de la liste
                        et des recherches, documents rattachés conservés).
                        Lignes inactives (toggle « Afficher les inactives »)
                        : badge gris SANS toggle — la réactivation vit dans
                        les actions (bouton Activer, direct). */}
                    {showInactive ? (
                      <span className="hub-badge ged-badge-muted">Inactive</span>
                    ) : (
                      <label className="hub-switch">
                        <input
                          type="checkbox"
                          checked
                          disabled={busyId === person.extId}
                          onChange={() => openDeactivate(person)}
                          aria-label={`Désactiver la fiche ${[person.nom, person.prenom].filter(Boolean).join(' ')}`}
                        />
                        <span className="text-muted text-xs">Oui</span>
                      </label>
                    )}
                  </td>
                  <td>
                    <div style={{ display: 'flex', gap: 'var(--hub-space-1)' }}>
                      {showInactive && (
                        <button
                          type="button"
                          className="hub-button hub-button-secondary hub-button--sm"
                          onClick={() => openReactivate(person)}
                          disabled={busyId === person.extId}
                          title="Réactiver la fiche (redevient active dans la recherche)"
                        >
                          Activer
                        </button>
                      )}
                      <button
                        type="button"
                        className="hub-button hub-button-secondary hub-button--sm"
                        onClick={() => openEdit(person)}
                        disabled={busyId === person.extId}
                        title="Modifier la personne"
                      >
                        <Pencil size={14} className="hub-icon" aria-hidden="true" />
                      </button>
                      <button
                        type="button"
                        className="hub-button hub-button--danger hub-button--sm"
                        onClick={() => setToDelete(person)}
                        disabled={busyId === person.extId}
                        title="Supprimer définitivement (refusée si des documents sont rattachés)"
                      >
                        <Trash2 size={14} className="hub-icon" aria-hidden="true" />
                      </button>
                    </div>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}

      {editing && <PersonEditForm person={editing} onClose={() => setEditing(null)} />}

      <ConfirmDialog
        open={Boolean(toDelete)}
        title={`Supprimer « ${toDelete ? [toDelete.nom, toDelete.prenom].filter(Boolean).join(' ') : ''} » ?`}
        confirmLabel="Supprimer"
        danger
        pending={busyId === toDelete?.extId}
        onClose={() => setToDelete(null)}
        onConfirm={() => {
          if (!toDelete) return
          setBusyId(toDelete.extId)
          deletePerson.mutate(
            { id: toDelete.extId },
            {
              onSettled: () => {
                setToDelete(null)
                clearBusy(toDelete.extId)
              },
            },
          )
        }}
      >
        <p>
          Suppression définitive de la fiche. Si des documents y sont rattachés, le serveur la
          refusera (« Impossible : N document(s) rattaché(s) à cette personne ») — désactivez-la
          alors plutôt (toggle ci-dessus).
        </p>
      </ConfirmDialog>

      <ConfirmDialog
        open={Boolean(toDeactivate)}
        title={`Désactiver « ${toDeactivate ? [toDeactivate.nom, toDeactivate.prenom].filter(Boolean).join(' ') : ''} » ?`}
        confirmLabel="Désactiver"
        pending={loadingFull || busyId === toDeactivate?.extId}
        onClose={closeDeactivateGuarded}
        onConfirm={async () => {
          // Cible lue depuis la ref (et plus la closure d'état) : une
          // annulation pendant le fetch la met à null → guard post-await.
          const target = toDeactivateRef.current
          if (!target) return
          setBusyId(target.extId)
          // Rechargement AVANT le PUT (remplacement complet, fix perte de
          // notes) : les notes de la fiche complète sont retranscrites —
          // sinon désactiver = remise à NULL silencieuse.
          const full = await loadFullPerson(target)
          // Fenêtre réseau du rechargement : une annulation (backdrop,
          // croix, Annuler) a vidé la ref → JAMAIS de PUT malgré
          // l'annulation explicite (review round 2).
          if (!toDeactivateRef.current) {
            clearBusy(target.extId)
            return
          }
          if (!full) {
            // Échec du rechargement : le banner vit en SECTION, derrière
            // l'overlay du dialog → fermer pour le rendre visible (miroir
            // onSettled des mutations, qui ferme aussi sur erreur).
            closeDeactivate()
            clearBusy(target.extId)
            return
          }
          deactivatePerson.mutate(
            {
              id: target.extId,
              body: {
                kind: full.kind ?? target.kind,
                nom: full.nom ?? target.nom,
                prenom: full.prenom ?? target.prenom,
                dossierRef: (full.dossierRef ?? target.dossierRef) || undefined,
                actif: false,
                notes: full.notes ?? undefined,
              },
            },
            {
              onSettled: () => {
                closeDeactivate()
                clearBusy(target.extId)
              },
            },
          )
        }}
      >
        <p>
          Les documents rattachés conservent leur rattachement, mais la personne n'apparaîtra plus
          dans la recherche.
        </p>
      </ConfirmDialog>
    </section>
  )
}

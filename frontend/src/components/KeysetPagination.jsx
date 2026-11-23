// SPDX-License-Identifier: MIT
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

// Pagination keyset (vague 2 Task 7, mode liste uniquement) : le fenêtrage
// par curseur opaque ne renvoie NI total NI numéro de page (pas de COUNT
// côté backend — cf. routes/documents.rs), donc la navigation se réduit à
// précédent/suivant et la borne « Page x / y » devient la mention discrète
// « Fin de la liste » quand hasMore passe à false. Props : hasMore,
// onPrev, onNext, canPrev (pile de curseurs non vide — impossible de
// reculer avant la première page).
export default function KeysetPagination({ hasMore, onPrev, onNext, canPrev }) {
  return (
    <div
      className="hub-toolbar"
      style={{ minHeight: 'auto', paddingTop: 'var(--hub-space-2)', paddingBottom: 0 }}
    >
      <div style={{ display: 'flex', gap: 'var(--hub-space-2)' }}>
        <button
          type="button"
          className="hub-button hub-button-secondary hub-button--sm"
          onClick={onPrev}
          disabled={!canPrev}
        >
          Précédent
        </button>
        <button
          type="button"
          className="hub-button hub-button-secondary hub-button--sm"
          onClick={onNext}
          disabled={!hasMore}
        >
          Suivant
        </button>
      </div>
      {!hasMore && <span className="text-muted text-xs">Fin de la liste</span>}
    </div>
  )
}

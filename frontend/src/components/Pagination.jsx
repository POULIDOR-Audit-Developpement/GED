// Pagination serveur (convention parc : jamais paginer côté client).
// Props : page (1-based), pageSize, total, onPage(nouvellePage).
export default function Pagination({ page, pageSize, total, onPage }) {
  const pageCount = Math.max(1, Math.ceil((total || 0) / (pageSize || 1)))
  const from = total === 0 ? 0 : (page - 1) * pageSize + 1
  const to = Math.min(page * pageSize, total || 0)
  return (
    <div
      className="hub-toolbar"
      style={{ minHeight: 'auto', paddingTop: 'var(--hub-space-2)', paddingBottom: 0 }}
    >
      <span style={{ color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
        {total} résultat{total > 1 ? 's' : ''}
        {total > 0 ? ` · ${from}–${to} sur ${total}` : ''}
      </span>
      <div style={{ display: 'flex', gap: 'var(--hub-space-2)' }}>
        <button
          type="button"
          className="hub-button hub-button-secondary hub-button--sm"
          onClick={() => onPage(page - 1)}
          disabled={page <= 1}
        >
          Précédent
        </button>
        <span
          style={{
            alignSelf: 'center',
            color: 'var(--hub-color-muted)',
            fontSize: 'var(--hub-font-size-sm)',
          }}
        >
          Page {page} / {pageCount}
        </span>
        <button
          type="button"
          className="hub-button hub-button-secondary hub-button--sm"
          onClick={() => onPage(page + 1)}
          disabled={page >= pageCount}
        >
          Suivant
        </button>
      </div>
    </div>
  )
}

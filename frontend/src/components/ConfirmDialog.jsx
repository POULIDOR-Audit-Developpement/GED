import { X } from 'lucide-react'

// Dialogue de confirmation minimal (classes hub-modal du design system —
// le composant React Modal du bundle HUBCSS n'est pas vendorisé dans l'app,
// seules les classes CSS le sont : markup équivalent à la recette HOW2USE).
// Usage : <ConfirmDialog open title onClose onConfirm pending>…</ConfirmDialog>
export default function ConfirmDialog({
  open,
  title,
  children,
  confirmLabel = 'Confirmer',
  cancelLabel = 'Annuler',
  danger = false,
  pending = false,
  onClose,
  onConfirm,
}) {
  if (!open) return null
  return (
    <div className="hub-modal-backdrop" onClick={onClose}>
      <div
        className="hub-modal hub-modal--sm"
        role="dialog"
        aria-modal="true"
        aria-label={typeof title === 'string' ? title : 'Confirmation'}
        onClick={(event) => event.stopPropagation()}
      >
        <div className="hub-modal-header">
          <h2 className="hub-modal-title">{title}</h2>
          <button type="button" className="hub-icon-button" aria-label="Fermer" onClick={onClose}>
            <X size={16} />
          </button>
        </div>
        <div className="hub-modal-body">{children}</div>
        <div className="hub-modal-footer">
          <button type="button" className="hub-button hub-button-secondary" onClick={onClose}>
            {cancelLabel}
          </button>
          <button
            type="button"
            className={danger ? 'hub-button hub-button--danger' : 'hub-button'}
            onClick={onConfirm}
            disabled={pending}
          >
            {confirmLabel}
          </button>
        </div>
      </div>
    </div>
  )
}

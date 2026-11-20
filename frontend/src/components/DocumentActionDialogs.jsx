import ConfirmDialog from './ConfirmDialog.jsx'
import DocumentEditDialog from './DocumentEditDialog.jsx'

// Boîtes d'action associées à useDocumentActions (Task 11) : confirmation de
// suppression + édition de métadonnées. Rendu unique partagé par
// DocumentsView et PersonDetail (l'erreur éventuelle est affichée par la vue
// hôte via actions.error).
export default function DocumentActionDialogs({ actions, types = [] }) {
  return (
    <>
      {actions.editDoc && (
        <DocumentEditDialog
          doc={actions.editDoc}
          types={types}
          onClose={actions.closeEdit}
        />
      )}
      <ConfirmDialog
        open={Boolean(actions.deleteDoc)}
        title={`Supprimer « ${actions.deleteDoc?.titre ?? ''} » ?`}
        confirmLabel="Supprimer"
        danger
        pending={actions.pending}
        onClose={actions.cancelDelete}
        onConfirm={() => actions.remove(actions.deleteDoc)}
      >
        <p>
          Le document sera retiré des listes (suppression logique) ; le fichier reste conservé
          sur le volume de stockage.
        </p>
      </ConfirmDialog>
    </>
  )
}

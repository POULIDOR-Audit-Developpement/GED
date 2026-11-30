import ConfirmDialog from './ConfirmDialog.jsx'
import DocumentEditDialog from './DocumentEditDialog.jsx'
import ShareFtDialog from './ShareFtDialog.jsx'

// Boîtes d'action associées à useDocumentActions (Tasks 11-12) : confirmation
// de suppression, édition de métadonnées, partage FileTransfert. Rendu unique
// partagé par DocumentsView et DeadlinesView (l'erreur éventuelle est affichée
// par la vue hôte via actions.error).
export default function DocumentActionDialogs({ actions, types = [] }) {
  return (
    <>
      {actions.editDoc && (
        <DocumentEditDialog
          doc={actions.editDoc}
          types={types}
          onClose={actions.closeEdit}
          /* Menu contextuel (Task 10) : le doc porte la section d'ancrage
             quand il vient de « Modifier les métadonnées » (clic droit). */
          initialSection={actions.editDoc._initialSection ?? null}
        />
      )}
      {actions.shareDoc && (
        <ShareFtDialog doc={actions.shareDoc} onClose={actions.closeShare} />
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

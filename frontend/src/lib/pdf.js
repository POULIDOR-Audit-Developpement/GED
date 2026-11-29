// Garde « est-ce visible dans le viewer ? » côté client — l'action œil ne
// rend le bouton Visualiser que pour un filename reconnu (insensible à la
// casse). La vérification RÉELLE reste le Content-Type de la réponse dans
// le viewer (Review Focus 3 : filename menteur → erreur propre, jamais un
// canvas corrompu).
export function isPdfDocument(doc) {
  return typeof doc?.filename === 'string' && doc.filename.toLowerCase().endsWith('.pdf')
}

// v3 (Task 5, plan 2026-11-29-ged-generalisation) : le viewer embarqué
// affiche aussi les images courantes — même mécanique de garde client par
// extension, même règle : la vérification RÉELLE reste le Content-Type de
// la réponse (« image/* » attendu du backend, sinon erreur dédiée).
const IMAGE_EXTENSIONS = ['.png', '.jpg', '.jpeg', '.webp', '.gif']
export function isImageDocument(doc) {
  return IMAGE_EXTENSIONS.some((ext) =>
    typeof doc?.filename === 'string' && doc.filename.toLowerCase().endsWith(ext))
}
export function isViewableDocument(doc) {
  return isPdfDocument(doc) || isImageDocument(doc)
}

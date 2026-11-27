// Garde « est-ce un PDF ? » côté client — l'action œil (Task 4) ne rend le
// bouton Visualiser que pour un filename finissant par .pdf (insensible à la
// casse). La vérification RÉELLE reste le Content-Type de la réponse dans le
// viewer (Review Focus 3 : filename menteur → erreur propre, jamais un
// canvas corrompu).
export function isPdfDocument(doc) {
  return typeof doc?.filename === 'string' && doc.filename.toLowerCase().endsWith('.pdf')
}

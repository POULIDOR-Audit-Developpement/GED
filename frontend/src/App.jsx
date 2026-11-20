import { useState } from 'react'
import { useAuth, useConfig, useApiQuery, useApiMutation } from '@poulidor/hub-socle'
import { LoginPrompt } from '@poulidor/hub-socle'
import { MessageBanner } from '@poulidor/hub-socle'

function App() {
  const config = useConfig()
  const { isAuthenticated } = useAuth()
  const [name, setName] = useState('')

  // Lecture authentifiée : Bearer injecté automatiquement, no-op si non connecté
  // (auth: true → requête désactivée sans token), refresh auto sur 401.
  const itemsQuery = useApiQuery({ queryKey: ['items'], endpoint: '/api/items', auth: true })
  const items = itemsQuery.data || []

  // Mutations authentifiées (Bearer auto) + invalidation du cache ['items'].
  const addItem = useApiMutation({ endpoint: '/api/items', method: 'POST', invalidateKeys: [['items']] })
  const removeItem = useApiMutation({
    endpoint: ({ id }) => `/api/items/${id}`,
    method: 'DELETE',
    invalidateKeys: [['items']],
  })

  // Erreurs toujours affichables : detail (string OU tableau 422) / message / String
  // (évite le rendu « [object Object] » quand detail est un objet de validation).
  const formatError = (err) => {
    if (!err) return null
    return err.detail || err.message || String(err)
  }
  const error = formatError(itemsQuery.error) || formatError(addItem.error) || formatError(removeItem.error)

  if (!config.loaded) {
    return (
      <div style={{ display: 'flex', justifyContent: 'center', padding: 48 }}>
        <p>Chargement de la configuration...</p>
      </div>
    )
  }

  const submitAdd = (e) => {
    e.preventDefault()
    addItem.mutate({ name }, { onSuccess: () => setName('') })
  }

  return (
    <div style={{ maxWidth: 720, margin: '0 auto', padding: 24 }}>
      <MessageBanner />
      {!isAuthenticated ? (
        <LoginPrompt />
      ) : (
        <>
          <h1>GED Aide à Domicile</h1>
          <form onSubmit={submitAdd} style={{ display: 'flex', gap: 8, margin: '16px 0' }}>
            <input
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder="Nouvel item"
              style={{ flex: 1, padding: 8 }}
            />
            <button type="submit" disabled={addItem.isPending}>Ajouter</button>
          </form>
          {error && <p role="alert">{error}</p>}
          {itemsQuery.isLoading && <p>Chargement...</p>}
          <ul style={{ listStyle: 'none', padding: 0 }}>
            {items.map((i) => (
              <li key={i.id} style={{ display: 'flex', justifyContent: 'space-between', padding: 8, borderBottom: '1px solid #e2e8f0' }}>
                <span>{i.name}</span>
                <button onClick={() => removeItem.mutate({ id: i.id })}>Supprimer</button>
              </li>
            ))}
          </ul>
        </>
      )}
    </div>
  )
}

export default App

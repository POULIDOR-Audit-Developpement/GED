import { useEffect, useState } from 'react'
import { useAuth, useConfig } from '@poulidor/hub-socle'
import { LoginPrompt, MessageBanner, MessageArchive } from '@poulidor/hub-socle'
import Header from '@poulidor/hub-socle/components/Header.jsx'
import DashboardView from './components/DashboardView'
import DocumentsView from './components/DocumentsView'
import PersonsView from './components/PersonsView'
import DeadlinesView from './components/DeadlinesView'
import AdminView from './components/AdminView'

// Shell GED — navigation par onglets SANS routeur (convention parc, spec §6) :
// état local activeTab. Documents / Échéances / Admin sont des placeholders
// jusqu'aux Tasks 11-12 du plan 2026-11-20-ged-am.
//
// Identités externes (plan 2026-11-22-ged-identities-ged-am, Task 9) : les
// fiches internes disparaissent (onglet + détail) — les documents se
// rattachent aux identités proxy-metier à l'upload (PersonSearchField dans
// DocumentUpload).
//
// Onglet « Personnes » (design 2026-12-02-fiche-personne, Task 3, spec
// §5.2) : consultation clients/salariés, visible de tout utilisateur
// authentifié (le serveur applique le seuil `persons_lookup` et son 403
// s'affiche banalement). Entrée secondaire : la chip « Fiche » des
// résultats PersonSearchField (dépôt, édition) — App route le seed
// { person, nonce } vers la vue (fiche ouverte directe, miroir
// documentsSeed).
//
// Rôles (socle useAuth.hasMinRole, hiérarchie viewer<user<manager<admin) :
// - Admin : onglet visible ET accessible admin uniquement ;
// - écriture (dépôt, actions documents) : manager+ ;
// - consultation : user+ (tout utilisateur authentifié de l'app).

const TABS = [
  { id: 'dashboard', label: 'Tableau de bord' },
  { id: 'documents', label: 'Documents' },
  { id: 'personnes', label: 'Personnes' },
  { id: 'deadlines', label: 'Échéances' },
  { id: 'admin', label: 'Admin', adminOnly: true },
]

function App() {
  const config = useConfig()
  const { isAuthenticated, hasMinRole } = useAuth()
  const isAdmin = isAuthenticated && Boolean(hasMinRole?.('admin'))
  const canWrite = isAuthenticated && Boolean(hasMinRole?.('manager'))

  const [activeTab, setActiveTab] = useState('dashboard')
  // Seeds de recherche (recherche globale du dashboard → vue Documents) :
  // un nonce force la resynchronisation même à q identique.
  const [documentsSeed, setDocumentsSeed] = useState(null) // { filters, nonce }
  // Seed fiche personne (chip « Fiche » de PersonSearchField → onglet
  // Personnes, design 2026-12-02-fiche-personne) : même mécanisme de nonce.
  const [personsSeed, setPersonsSeed] = useState(null) // { person, nonce }

  // Thème (contrat root.jsx du template de référence) : data-theme sur
  // <html> + persistance localStorage, bascule par le Header socle.
  const [theme, setTheme] = useState(() => localStorage.getItem('theme') || 'light')
  useEffect(() => {
    document.documentElement.setAttribute('data-theme', theme)
    localStorage.setItem('theme', theme)
  }, [theme])
  const toggleTheme = () => setTheme((prev) => (prev === 'dark' ? 'light' : 'dark'))

  // Garde : onglet Admin perdu si le rôle change en cours de session.
  useEffect(() => {
    if (activeTab === 'admin' && !isAdmin) setActiveTab('dashboard')
  }, [activeTab, isAdmin])

  if (!config.loaded) {
    return (
      <div className="loading">
        <p>Chargement de la configuration…</p>
      </div>
    )
  }

  const searchDocuments = (q) => {
    setDocumentsSeed({ filters: { q: q || undefined }, nonce: Date.now() })
    setActiveTab('documents')
  }
  const openDocuments = (filters) => {
    setDocumentsSeed({ filters, nonce: Date.now() })
    setActiveTab('documents')
  }
  // Chip « Fiche » (spec §5.4) : navigation vers l'onglet Personnes avec
  // la fiche ouverte — le seed survit au changement d'onglet (la vue le
  // consomme au montage/effet, convention documentsSeed).
  const openFiche = (person) => {
    setPersonsSeed({ person, nonce: Date.now() })
    setActiveTab('personnes')
  }
  // Lien échéance → document : bascule sur Documents pré-filtré (q = titre
  // du document — l'identité liée n'est plus un filtre, Task 9 : le filtre
  // identité du front est le kind client/salarié via BadgeFilter).
  const openDocumentFromDeadline = (doc) => {
    openDocuments({
      q: doc.titre || undefined,
    })
  }

  const visibleTabs = TABS.filter((tab) => !tab.adminOnly || isAdmin)

  return (
    <div className="hub-shell">
      <Header theme={theme} toggleTheme={toggleTheme} />
      <MessageBanner />
      {!isAuthenticated ? (
        <main className="hub-container">
          <LoginPrompt />
        </main>
      ) : (
        <>
          <header
            className="hub-container"
            style={{
              paddingTop: 'var(--hub-space-5)',
              paddingBottom: 'var(--hub-space-2)',
            }}
          >
            <nav
              className="hub-segmented"
              aria-label="Navigation principale"
              style={{
                display: 'flex',
                marginTop: 'var(--hub-space-4)',
                alignSelf: 'flex-start',
              }}
            >
              {visibleTabs.map((tab) => (
                <button
                  key={tab.id}
                  type="button"
                  aria-pressed={activeTab === tab.id}
                  onClick={() => setActiveTab(tab.id)}
                >
                  {tab.label}
                </button>
              ))}
            </nav>
          </header>

          <main className="hub-container" style={{ paddingBottom: 'var(--hub-space-8)' }}>
            {activeTab === 'dashboard' ? (
              <DashboardView
                onSearchDocuments={searchDocuments}
                onOpenTab={setActiveTab}
              />
            ) : activeTab === 'documents' ? (
              <DocumentsView
                canWrite={canWrite}
                searchSeed={documentsSeed}
                onOpenFiche={openFiche}
              />
            ) : activeTab === 'personnes' ? (
              <PersonsView seed={personsSeed} />
            ) : activeTab === 'deadlines' ? (
              <DeadlinesView onOpenDocument={openDocumentFromDeadline} />
            ) : (
              <AdminView />
            )}
          </main>
        </>
      )}
      {/* Messagerie Hub (SSE) — flottants, null si non authentifié */}
      <MessageArchive />
    </div>
  )
}

export default App

import { useEffect, useState } from 'react'
import { useAuth, useConfig } from '@poulidor/hub-socle'
import { LoginPrompt, MessageBanner, MessageArchive } from '@poulidor/hub-socle'
import Header from '@poulidor/hub-socle/components/Header.jsx'
import DashboardView from './components/DashboardView'
import DocumentsView from './components/DocumentsView'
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
// Rôles (socle useAuth.hasMinRole, hiérarchie viewer<user<manager<admin) :
// - Admin : onglet visible ET accessible admin uniquement ;
// - écriture (dépôt, actions documents) : manager+ ;
// - consultation : user+ (tout utilisateur authentifié de l'app).

const TABS = [
  { id: 'dashboard', label: 'Tableau de bord' },
  { id: 'documents', label: 'Documents' },
  { id: 'deadlines', label: 'Échéances' },
  { id: 'admin', label: 'Admin', adminOnly: true },
]

function App() {
  const config = useConfig()
  const { isAuthenticated, user, hasMinRole } = useAuth()
  const isAdmin = isAuthenticated && Boolean(hasMinRole?.('admin'))
  const canWrite = isAuthenticated && Boolean(hasMinRole?.('manager'))

  const [activeTab, setActiveTab] = useState('dashboard')
  // Seeds de recherche (recherche globale du dashboard → vue Documents) :
  // un nonce force la resynchronisation même à q identique.
  const [documentsSeed, setDocumentsSeed] = useState(null) // { filters, nonce }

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
            <div
              style={{
                display: 'flex',
                alignItems: 'baseline',
                justifyContent: 'space-between',
                gap: 'var(--hub-space-4)',
                flexWrap: 'wrap',
              }}
            >
              <h1 style={{ margin: 0, fontSize: 'var(--hub-font-size-2xl)' }}>
                GED
              </h1>
              <span style={{ color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
                {user?.sub}
                {isAdmin ? ' · admin' : canWrite ? ' · manager' : ' · consultation'}
              </span>
            </div>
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
              <DocumentsView canWrite={canWrite} searchSeed={documentsSeed} />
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

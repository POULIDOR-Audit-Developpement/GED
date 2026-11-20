import { useEffect, useState } from 'react'
import { useAuth, useConfig } from '@poulidor/hub-socle'
import { LoginPrompt, MessageBanner } from '@poulidor/hub-socle'
import DashboardView from './components/DashboardView'
import FichesView from './components/FichesView'
import PersonDetail from './components/PersonDetail'
import DocumentsView from './components/DocumentsView'
import DeadlinesView from './components/DeadlinesView'
import AdminView from './components/AdminView'

// Shell GED — navigation par onglets SANS routeur (convention parc, spec §6) :
// état local activeTab. Documents / Échéances / Admin sont des placeholders
// jusqu'aux Tasks 11-12 du plan 2026-11-20-ged-am.
//
// Rôles (socle useAuth.hasMinRole, hiérarchie viewer<user<manager<admin) :
// - Admin : onglet visible ET accessible admin uniquement ;
// - écriture (dépôt, création/édition fiche, actions documents) : manager+ ;
// - consultation : user+ (tout utilisateur authentifié de l'app).

const TABS = [
  { id: 'dashboard', label: 'Tableau de bord' },
  { id: 'fiches', label: 'Fiches' },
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
  const [openPersonId, setOpenPersonId] = useState(null)
  // Seeds de recherche (recherche globale du dashboard → vues cibles) :
  // un nonce force la resynchronisation même à q identique.
  const [fichesSeed, setFichesSeed] = useState(null) // { q, nonce }
  const [documentsSeed, setDocumentsSeed] = useState(null) // { filters, nonce }

  // Garde : onglet Admin perdu si le rôle change en cours de session.
  useEffect(() => {
    if (activeTab === 'admin' && !isAdmin) setActiveTab('dashboard')
  }, [activeTab, isAdmin])

  if (!config.loaded) {
    return (
      <div style={{ display: 'flex', justifyContent: 'center', padding: 48 }}>
        <p>Chargement de la configuration…</p>
      </div>
    )
  }

  const searchFiches = (q) => {
    setFichesSeed({ q, nonce: Date.now() })
    setOpenPersonId(null)
    setActiveTab('fiches')
  }
  const searchDocuments = (q) => {
    setDocumentsSeed({ filters: { q: q || undefined }, nonce: Date.now() })
    setOpenPersonId(null)
    setActiveTab('documents')
  }
  const openDocuments = (filters) => {
    setDocumentsSeed({ filters, nonce: Date.now() })
    setOpenPersonId(null)
    setActiveTab('documents')
  }
  // Lien échéance → document : bascule sur Documents pré-filtré (q = titre
  // du document + fiche liée le cas échéant).
  const openDocumentFromDeadline = (doc) => {
    openDocuments({
      q: doc.titre || undefined,
      person_id: doc.person_id || undefined,
    })
  }

  const visibleTabs = TABS.filter((tab) => !tab.adminOnly || isAdmin)

  return (
    <div className="hub-shell">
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
                GED Aide à Domicile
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
                  onClick={() => {
                    setOpenPersonId(null)
                    setActiveTab(tab.id)
                  }}
                >
                  {tab.label}
                </button>
              ))}
            </nav>
          </header>

          <main className="hub-container" style={{ paddingBottom: 'var(--hub-space-8)' }}>
            {openPersonId ? (
              <PersonDetail
                personId={openPersonId}
                canWrite={canWrite}
                onBack={() => setOpenPersonId(null)}
              />
            ) : activeTab === 'dashboard' ? (
              <DashboardView
                onSearchFiches={searchFiches}
                onSearchDocuments={searchDocuments}
                onOpenTab={(tabId) => {
                  setOpenPersonId(null)
                  setActiveTab(tabId)
                }}
              />
            ) : activeTab === 'fiches' ? (
              <FichesView
                canWrite={canWrite}
                searchSeed={fichesSeed}
                onOpenPerson={setOpenPersonId}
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
    </div>
  )
}

export default App

import React from 'react'
import ReactDOM from 'react-dom/client'
import { QueryClientProvider } from '@tanstack/react-query'
import App from './App'
// Tout le socle est importé du paquet @poulidor/hub-socle (index.js exporte
// ErrorBoundary, ConfigProvider, AuthProvider, queryClient, LoginPrompt...).
import { ErrorBoundary } from '@poulidor/hub-socle'
import { ConfigProvider } from '@poulidor/hub-socle'
import { AuthProvider } from '@poulidor/hub-socle'
import { queryClient } from '@poulidor/hub-socle'
import './styles/index.css'

// Arbre providers : ErrorBoundary > ConfigProvider > AuthProvider > QueryClientProvider
ReactDOM.createRoot(document.getElementById('root')).render(
  <React.StrictMode>
    <ErrorBoundary>
      <ConfigProvider>
        <AuthProvider>
          <QueryClientProvider client={queryClient}>
            <App />
          </QueryClientProvider>
        </AuthProvider>
      </ConfigProvider>
    </ErrorBoundary>
  </React.StrictMode>
)

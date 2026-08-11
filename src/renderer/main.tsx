import React from 'react'
import ReactDOM from 'react-dom/client'
import App from './App'
import './styles.css'

// Window chrome differs per platform: macOS hides the title bar, so the app has
// to provide its own drag regions and keep clear of the traffic lights.
document.documentElement.dataset.platform = window.api.platform

ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>
)

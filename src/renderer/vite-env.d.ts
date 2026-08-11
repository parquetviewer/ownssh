/// <reference types="vite/client" />

declare global {
  interface File {
    /**
     * Absolute path of a file dropped from the OS.
     * Electron-only, and removed in Electron 32+ — when the runtime is upgraded
     * this must become webUtils.getPathForFile() exposed through the preload.
     */
    readonly path: string
  }
}

export {}

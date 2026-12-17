// bridge.js — JS integration layer for oc-wasm.
//
// Provides three services on globalThis.rscode:
//   rscode.fs  — OPFS-backed filesystem (read/write/list/mkdir/remove)
//   rscode.py  — Python execution via Pyodide Web Worker
//   rscode.db  — IndexedDB persistence for session snapshots
//
// This is the "backplane" that lets oc-wasm (WASM), rscode-web (WASM), and
// Waspy/Pyodide (WASM/JS) share a filesystem and communicate.

(function () {
  "use strict";

  const DB_NAME = "oc-wasm";
  const DB_VERSION = 1;
  const STORE_NAME = "snapshots";
  const SNAPSHOT_KEY = "engine_state";

  // ---------------------------------------------------------------------------
  // IndexedDB persistence
  // ---------------------------------------------------------------------------

  let dbPromise = null;

  function openDB() {
    if (dbPromise) return dbPromise;
    dbPromise = new Promise((resolve, reject) => {
      const req = indexedDB.open(DB_NAME, DB_VERSION);
      req.onupgradeneeded = () => {
        const db = req.result;
        if (!db.objectStoreNames.contains(STORE_NAME)) {
          db.createObjectStore(STORE_NAME);
        }
      };
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => reject(req.error);
    });
    return dbPromise;
  }

  async function dbSave(key, value) {
    const db = await openDB();
    return new Promise((resolve, reject) => {
      const tx = db.transaction(STORE_NAME, "readwrite");
      tx.objectStore(STORE_NAME).put(value, key);
      tx.oncomplete = () => resolve();
      tx.onerror = () => reject(tx.error);
    });
  }

  async function dbLoad(key) {
    const db = await openDB();
    return new Promise((resolve, reject) => {
      const tx = db.transaction(STORE_NAME, "readonly");
      const req = tx.objectStore(STORE_NAME).get(key);
      req.onsuccess = () => resolve(req.result ?? null);
      req.onerror = () => reject(req.error);
    });
  }

  // ---------------------------------------------------------------------------
  // OPFS filesystem adapter
  // ---------------------------------------------------------------------------

  let opfsRoot = null;

  async function getRoot() {
    if (opfsRoot) return opfsRoot;
    opfsRoot = await navigator.storage.getDirectory();
    return opfsRoot;
  }

  // Resolve a path like "src/main.py" to a FileSystemFileHandle.
  // Creates intermediate directories if create=true.
  async function resolvePath(path, create = false) {
    const root = await getRoot();
    const parts = path.split("/").filter((p) => p.length > 0);
    if (parts.length === 0) return { dir: root, name: "" };

    let dir = root;
    for (let i = 0; i < parts.length - 1; i++) {
      dir = await dir.getDirectoryHandle(parts[i], { create });
    }
    return { dir, name: parts[parts.length - 1] };
  }

  async function fsRead(path) {
    try {
      const { dir, name } = await resolvePath(path, false);
      const fileHandle = await dir.getFileHandle(name, { create: false });
      const file = await fileHandle.getFile();
      return await file.text();
    } catch (e) {
      throw new Error(`read ${path}: ${e.message}`);
    }
  }

  async function fsWrite(path, content) {
    try {
      const { dir, name } = await resolvePath(path, true);
      const fileHandle = await dir.getFileHandle(name, { create: true });
      const writable = await fileHandle.createWritable();
      await writable.write(content);
      await writable.close();
      return 1;
    } catch (e) {
      throw new Error(`write ${path}: ${e.message}`);
    }
  }

  async function fsList(path) {
    try {
      const root = await getRoot();
      let dir = root;
      if (path && path !== "." && path !== "/") {
        const parts = path.split("/").filter((p) => p.length > 0);
        for (const part of parts) {
          dir = await dir.getDirectoryHandle(part, { create: false });
        }
      }
      const entries = [];
      for await (const [name, handle] of dir.entries()) {
        entries.push({
          name,
          path: path && path !== "." ? `${path}/${name}` : name,
          type: handle.kind, // "file" or "directory"
        });
      }
      return JSON.stringify(entries);
    } catch (e) {
      throw new Error(`list ${path}: ${e.message}`);
    }
  }

  async function fsMkdir(path) {
    try {
      await resolvePath(path + "/placeholder", true);
      return 1;
    } catch (e) {
      throw new Error(`mkdir ${path}: ${e.message}`);
    }
  }

  async function fsRemove(path) {
    try {
      const { dir, name } = await resolvePath(path, false);
      await dir.removeEntry(name, { recursive: true });
      return 1;
    } catch (e) {
      throw new Error(`remove ${path}: ${e.message}`);
    }
  }

  // Recursively walk OPFS and return a flat list of all file paths.
  async function fsWalk(dir = null, prefix = "") {
    if (!dir) dir = await getRoot();
    const files = [];
    for await (const [name, handle] of dir.entries()) {
      const path = prefix ? `${prefix}/${name}` : name;
      if (handle.kind === "file") {
        files.push(path);
      } else {
        files.push(...(await fsWalk(handle, path)));
      }
    }
    return files;
  }

  // ---------------------------------------------------------------------------
  // Pyodide worker bridge
  // ---------------------------------------------------------------------------

  let pyWorker = null;
  let pyReady = null;
  let pyRequestId = 0;
  const pyPending = new Map();

  function initPyWorker() {
    if (pyWorker) return pyReady;
    pyWorker = new Worker("pyodide-worker.js");
    pyReady = new Promise((resolve, reject) => {
      const timeout = setTimeout(() => reject(new Error("Pyodide load timeout")), 60000);
      const handler = (e) => {
        if (e.data.type === "ready") {
          clearTimeout(timeout);
          pyWorker.removeEventListener("message", handler);
          resolve();
        } else if (e.data.type === "error" && !pyReady) {
          clearTimeout(timeout);
          reject(new Error(e.data.message));
        }
      };
      pyWorker.addEventListener("message", handler);
    });

    pyWorker.addEventListener("message", (e) => {
      const { type, id, result, error } = e.data;
      if (type === "result" && pyPending.has(id)) {
        const { resolve, reject } = pyPending.get(id);
        pyPending.delete(id);
        if (error) reject(new Error(error));
        else resolve(result);
      }
    });

    return pyReady;
  }

  async function pyRun(code) {
    await initPyWorker();

    // Sync OPFS files into Pyodide's MEMFS before running.
    const files = await fsWalk();
    const fileContents = {};
    for (const path of files) {
      try {
        fileContents[path] = await fsRead(path);
      } catch (_) {
        // Skip files that can't be read as text.
      }
    }

    const id = ++pyRequestId;
    return new Promise((resolve, reject) => {
      pyPending.set(id, { resolve, reject });
      pyWorker.postMessage({ type: "run", id, code, files: fileContents });
    }).then(async (resultJson) => {
      // Sync any files Pyodide wrote back to OPFS.
      try {
        const result = JSON.parse(resultJson);
        if (result.written_files) {
          for (const [path, content] of Object.entries(result.written_files)) {
            await fsWrite(path, content);
          }
        }
      } catch (_) {
        // Return the raw result if parsing fails.
      }
      return resultJson;
    });
  }

  // ---------------------------------------------------------------------------
  // Export on globalThis.rscode
  // ---------------------------------------------------------------------------

  globalThis.rscode = globalThis.rscode || {};

  globalThis.rscode.fs = {
    read: fsRead,
    write: fsWrite,
    list: fsList,
    mkdir: fsMkdir,
    remove: fsRemove,
    walk: fsWalk,
  };

  globalThis.rscode.py = {
    run: pyRun,
    init: initPyWorker,
  };

  globalThis.rscode.db = {
    save: dbSave,
    load: dbLoad,
    saveSnapshot: (json) => dbSave(SNAPSHOT_KEY, json),
    loadSnapshot: () => dbLoad(SNAPSHOT_KEY),
  };

  console.log("[bridge] rscode.fs, rscode.py, rscode.db ready");
})();

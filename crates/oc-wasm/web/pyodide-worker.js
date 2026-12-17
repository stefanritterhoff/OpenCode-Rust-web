// pyodide-worker.js — Pyodide Web Worker for Python execution.
//
// Loads Pyodide from CDN, syncs files from OPFS into MEMFS before each run,
// captures stdout/stderr, and syncs written files back.
//
// Message protocol:
//   → { type: "run", id, code, files: { path: content } }
//   ← { type: "result", id, result: JSON string }
//   ← { type: "ready" }  (once Pyodide is loaded)
//   ← { type: "error", message }  (on load failure)

let pyodide = null;

async function init() {
  if (pyodide) return;
  try {
    importScripts("https://cdn.jsdelivr.net/pyodide/v0.27.2/full/pyodide.js");
    pyodide = await loadPyodide({
      indexURL: "https://cdn.jsdelivr.net/pyodide/v0.27.2/full/",
    });
    postMessage({ type: "ready" });
  } catch (e) {
    postMessage({ type: "error", message: `Pyodide load failed: ${e.message}` });
  }
}

// Sync files from OPFS into Pyodide's MEMFS.
function syncFilesToMemfs(files) {
  for (const [path, content] of Object.entries(files)) {
    try {
      const parts = path.split("/").filter((p) => p.length > 0);
      let dir = "/";
      for (let i = 0; i < parts.length - 1; i++) {
        dir = dir === "/" ? `/${parts[i]}` : `${dir}/${parts[i]}`;
        try {
          pyodide.FS.mkdir(dir);
        } catch (_) {
          // Already exists.
        }
      }
      pyodide.FS.writeFile(`/${path}`, content, { encoding: "utf8" });
    } catch (e) {
      console.warn(`Failed to sync ${path}: ${e.message}`);
    }
  }
}

// Walk MEMFS and collect all files under / (excluding system dirs).
function syncFilesFromMemfs() {
  const written = {};
  const skipDirs = new Set(["/proc", "/sys", "/dev", "/tmp", "/lib", "/usr", "/etc", "/bin", "/home/pyodide"]);

  function walk(dir) {
    let entries;
    try {
      entries = pyodide.FS.readdir(dir);
    } catch (_) {
      return;
    }
    for (const entry of entries) {
      if (entry === "." || entry === "..") continue;
      const path = dir === "/" ? `/${entry}` : `${dir}/${entry}`;
      if (skipDirs.has(path)) continue;
      try {
        const stat = pyodide.FS.stat(path);
        if (pyodide.FS.isDir(stat.mode)) {
          walk(path);
        } else {
          const content = pyodide.FS.readFile(path, { encoding: "utf8" });
          // Only include files that don't start with _ (Pyodide internals).
          if (!entry.startsWith("_")) {
            written[path.slice(1)] = content; // strip leading /
          }
        }
      } catch (_) {
        // Skip files that can't be read.
      }
    }
  }

  walk("/");
  return written;
}

self.addEventListener("message", async (e) => {
  const { type, id, code, files } = e.data;

  if (type !== "run") return;

  if (!pyodide) {
    postMessage({ type: "result", id, result: JSON.stringify({ error: "Pyodide not loaded" }) });
    return;
  }

  try {
    // Sync input files into MEMFS.
    if (files) syncFilesToMemfs(files);

    // Capture stdout/stderr.
    let stdout = "";
    let stderr = "";
    pyodide.setStdout({ batched: (s) => { stdout += s + "\n"; } });
    pyodide.setStderr({ batched: (s) => { stderr += s + "\n"; } });

    // Run the code.
    let exitCode = 0;
    let result = null;
    try {
      result = await pyodide.runPythonAsync(code);
    } catch (pythonErr) {
      exitCode = 1;
      stderr += pythonErr.message;
    }

    // Sync written files back from MEMFS.
    const writtenFiles = syncFilesFromMemfs();

    const output = {
      stdout,
      stderr,
      exitCode,
      result: result !== undefined ? String(result) : null,
      written_files: writtenFiles,
    };

    postMessage({ type: "result", id, result: JSON.stringify(output) });
  } catch (e) {
    postMessage({ type: "result", id, result: JSON.stringify({ error: e.message }) });
  }
});

// Start loading Pyodide immediately.
init();

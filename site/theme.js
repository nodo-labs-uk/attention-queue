// Runs before the first paint so a saved light or dark choice never flashes.
// No data-theme attribute means auto: the system setting applies.
try {
  const t = localStorage.getItem("theme");
  if (t === "light" || t === "dark") document.documentElement.dataset.theme = t;
} catch {}

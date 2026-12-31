// Before the first paint, so the page does not flash in the wrong theme.
if (matchMedia('(prefers-color-scheme: light)').matches) document.documentElement.dataset.theme = 'light';
try {
  document.documentElement.dataset.theme = localStorage.skein_theme || document.documentElement.dataset.theme;
} catch {}

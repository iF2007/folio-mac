try {
  var stored = localStorage.getItem('folio-theme');
  var scheme = stored === 'light' ? 'light' : stored === 'system' ? 'light dark' : 'dark';
  var meta = document.querySelector('meta[name="color-scheme"]');
  if (meta) meta.setAttribute('content', scheme);
  if (
    scheme === 'light' ||
    (scheme === 'light dark' && window.matchMedia('(prefers-color-scheme: light)').matches)
  ) {
    document.documentElement.dataset.theme = 'light';
  } else {
    document.documentElement.dataset.theme = 'dark';
  }
} catch (e) {
  document.documentElement.dataset.theme = 'dark';
}

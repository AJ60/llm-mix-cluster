// Applies the persisted/legacy theme before first paint to avoid a light flash.
// Kept as an external same-origin script so the embedded UI can enforce
// `script-src 'self'` without inline-script exemptions.
(function () {
  try {
    var raw = localStorage.getItem('silica.settings.v1');
    var mode = raw ? JSON.parse(raw).themeMode || 'system' : null;
    if (!mode) mode = localStorage.getItem('silica.theme.v1') || 'dark';
    var isLight =
      mode === 'light' ||
      (mode === 'system' &&
        window.matchMedia &&
        !window.matchMedia('(prefers-color-scheme: dark)').matches);
    if (!isLight) document.documentElement.classList.add('dark');
  } catch (e) {
    document.documentElement.classList.add('dark');
  }
})();

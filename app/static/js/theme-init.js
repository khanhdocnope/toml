(function () {
  try {
    var t = localStorage.getItem('mangadl_theme') || 'system';
    var eff = (t === 'light' || t === 'dark')
      ? t
      : (window.matchMedia && window.matchMedia('(prefers-color-scheme: light)').matches ? 'light' : 'dark');
    document.documentElement.setAttribute('data-theme', eff);
  } catch (e) {}
})();

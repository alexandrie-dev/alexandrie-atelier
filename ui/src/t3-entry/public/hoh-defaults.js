// Выбирает тему HoH при первом запуске до отрисовки заставки в boot-theme.js.
(() => {
  try {
    const storage = window.localStorage;
    const preferenceKeys = [
      't3code:theme',
      't3code:theme-appearance-mode',
      't3code:theme-follow-system',
      't3code:theme-halves:v1',
    ];
    if (preferenceKeys.some((key) => storage.getItem(key) !== null)) return;

    storage.setItem('t3code:theme', 'hoh');
    storage.setItem('t3code:theme-appearance-mode', 'dark');
  } catch {}
})();

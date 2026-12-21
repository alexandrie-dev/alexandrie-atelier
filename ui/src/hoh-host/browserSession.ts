// Kept in this HTTPS origin only. The companion HttpOnly cookie is host-wide.
export function browserProof() {
  try { return localStorage.getItem('atelier.lan.browser') ?? ''; }
  catch { return ''; }
}

export function browserSession(action: 'session' | 'logout') {
  return fetch('/atelier/v1/browser/' + action, {
    method: 'POST', redirect: 'error', headers: { 'X-Atelier-Browser': browserProof() },
  });
}

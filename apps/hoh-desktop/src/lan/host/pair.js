'use strict';

const proofKey = 'atelier.lan.browser';
const proofHeaders = () => ({ 'X-Atelier-Browser': localStorage.getItem(proofKey) || '' });

async function checkSession() {
  const session = await fetch('/atelier/v1/browser/session', {
    method: 'POST', headers: proofHeaders(), redirect: 'error',
  });
  if (session.status === 401) {
    localStorage.clear();
    sessionStorage.clear();
  }
  return session.ok;
}

async function pair() {
  const token = location.pathname === '/pair' && location.hash.slice(1);
  const status = document.getElementById('status');
  const help = document.getElementById('help');
  if (!token) {
    // A cross-site navigation can omit a valid SameSite=Strict cookie. Check
    // again from this origin, also clearing data after revocation while offline.
    if (await checkSession().catch(() => false)) {
      location.replace(location.pathname === '/pair' ? '/' : location.href);
    }
    return;
  }
  history.replaceState(null, '', '/');
  status.textContent = 'Connecting to Atelier…';
  help.hidden = true;
  try {
    const response = await fetch('/atelier/v1/browser/pair', {
      method: 'POST',
      headers: { ...proofHeaders(), Authorization: 'Bearer ' + token },
      redirect: 'error',
    });
    if (response.status === 201) {
      const proof = response.headers.get('X-Atelier-Browser');
      if (!proof) throw new Error();
      localStorage.clear();
      sessionStorage.clear();
      localStorage.setItem(proofKey, proof);
    }
    // A bookmark to a spent link is still useful in the browser it already paired.
    if (response.ok || response.status === 403) {
      if (await checkSession()) {
        location.replace('/');
        return;
      }
      status.textContent = response.ok
        ? 'Allow cookies for this address, then create a new browser link.'
        : 'This link has expired, was cancelled or has already been used.';
    } else {
      status.textContent = 'Atelier could not add this browser. Check the paired devices on the host.';
    }
  } catch {
    status.textContent = 'Connection lost. Check that Atelier is running and sharing on this network.';
  }
  help.hidden = false;
}

void pair();

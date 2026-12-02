const key = 'hoh.whisper.resume';

type Resume = {
  owner: string;
  href: string;
  phase: 'pending' | 'start';
};

export function readWhisperResume(): Resume | null {
  try {
    const stored = sessionStorage.getItem(key);
    if (!stored) return null;
    const value = JSON.parse(stored) as Partial<Resume> | null;
    return value &&
      typeof value.owner === 'string' &&
      typeof value.href === 'string' &&
      value.href.startsWith('/') && !value.href.startsWith('//') && !value.href.includes('\\') &&
      (value.phase === 'pending' || value.phase === 'start')
      ? { owner: value.owner, href: value.href, phase: value.phase }
      : null;
  } catch {
    return null;
  }
}

export function writeWhisperResume(resume: Resume | null): void {
  try {
    if (resume) sessionStorage.setItem(key, JSON.stringify(resume));
    else sessionStorage.removeItem(key);
  } catch {
    // Voice settings remain usable if this window cannot store a return route.
  }
}

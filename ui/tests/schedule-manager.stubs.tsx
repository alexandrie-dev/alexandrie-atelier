import React from 'react';

export function SettingsPageContainer({ children }: { children: React.ReactNode }) {
  return <main>{children}</main>;
}

export function Button({ variant: _variant, size: _size, ...props }: React.ButtonHTMLAttributes<HTMLButtonElement> & { variant?: string; size?: string }) {
  return <button {...props} />;
}

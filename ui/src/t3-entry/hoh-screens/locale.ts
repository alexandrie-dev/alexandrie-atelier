export function localized(locale: string, english: string, russian: string): string {
  return locale.toLowerCase().startsWith('ru') ? russian : english;
}

export function localizedHomeError(locale: string, message: string): string {
  if (!locale.toLowerCase().startsWith('ru')) return message;
  const known: Readonly<Record<string, string>> = {
    'Home could not confirm that this chat is ready to mark done. Review the chat and retry.': 'Главная не смогла подтвердить, что чат можно завершить. Проверьте чат и повторите попытку.',
    'The answer was not confirmed. Try again.': 'Ответ не подтверждён. Повторите попытку.',
    'The chat host is not available. Try again.': 'Хост чата недоступен. Повторите попытку.',
    'the host did not confirm the action': 'хост не подтвердил действие',
  };
  if (known[message]) return known[message];
  const markDone = /^Could not mark (.+) done: (.+)$/.exec(message);
  if (markDone) return `Не удалось отметить «${markDone[1]}» завершённым: ${known[markDone[2]!] ?? markDone[2]}`;
  return message;
}

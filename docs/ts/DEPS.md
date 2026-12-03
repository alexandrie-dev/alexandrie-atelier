# Зависимости окна

Разрешение основателя: пакеты §1 docs/window.md и Tauri 2.12.x. Дополнения ниже нужны для типов и локальных бинарных backend при полном отказе от optionalDependencies. Других прямых зависимостей нет. Потолка числа пакетов нет.

## Машинная политика

```json
{
  "licenses": [
    "MIT",
    "Apache-2.0",
    "Apache-2.0 OR MIT",
    "MIT OR Apache-2.0",
    "ISC",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "OFL-1.1",
    "MPL-2.0",
    "CC0-1.0",
    "0BSD",
    "Apache-2.0 WITH LLVM-exception",
    "Unicode-3.0",
    "Zlib",
    "Unlicense"
  ],
  "direct": {
    "react": "19.3.1",
    "react-dom": "19.3.1",
    "@base-ui/react": "1.9.0",
    "zustand": "5.1.0",
    "lucide-react": "1.71.0",
    "class-variance-authority": "0.7.1",
    "tailwind-merge": "3.7.0",
    "@fontsource-variable/inter": "5.3.0",
    "@legendapp/list": "3.7.2",
    "pdfjs-dist": "6.5.438",
    "uplot": "1.6.32",
    "@tauri-apps/api": "2.12.4",
    "react-markdown": "10.1.0",
    "unified": "11.0.5",
    "remark-parse": "11.0.0",
    "remark-gfm": "4.0.1",
    "remark-math": "6.0.0",
    "micromark-extension-llm-math": "3.1.0",
    "remark-breaks": "4.0.0",
    "remark-rehype": "11.1.2",
    "rehype-raw": "7.0.0",
    "rehype-sanitize": "6.0.0",
    "vfile": "6.0.3",
    "hast-util-to-jsx-runtime": "2.3.6",
    "hast-util-to-html": "9.0.5",
    "html-url-attributes": "3.0.1",
    "mdast-util-from-markdown": "2.0.3",
    "micromark-util-combine-extensions": "2.0.1",
    "micromark-util-types": "2.0.2",
    "micromark-util-character": "2.1.1",
    "micromark-util-decode-string": "2.0.1",
    "micromark-extension-directive": "4.0.0",
    "mdast-util-directive": "3.1.0",
    "property-information": "7.2.0",
    "@types/hast": "3.0.5",
    "@types/mdast": "4.0.4",
    "katex": "0.18.10",
    "dompurify": "3.4.18",
    "pele": "1.8.0",
    "effect": "4.1.3",
    "@effect/atom-react": "4.1.2",
    "@tanstack/react-router": "1.170.10",
    "@tanstack/react-pacer": "0.19.4",
    "@dnd-kit/core": "6.3.1",
    "@dnd-kit/sortable": "10.0.0",
    "@dnd-kit/modifiers": "9.0.0",
    "@dnd-kit/utilities": "3.2.2",
    "culori": "4.0.2",
    "use-sync-external-store": "1.6.0",
    "jsonc-parser": "2.3.1",
    "entities": "4.5.0",
    "@noble/hashes": "1.8.0",
    "@noble/curves": "1.9.1",
    "get-east-asian-width": "1.6.0",
    "yaml": "2.9.0",
    "@daypicker/react": "10.0.1",
    "@tiptap/core": "3.31.3",
    "@tiptap/react": "3.31.3",
    "@tiptap/pm": "3.31.3",
    "@tiptap/starter-kit": "3.31.3",
    "@tiptap/extension-blockquote": "3.31.3",
    "@tiptap/extension-bold": "3.31.3",
    "@tiptap/extension-code": "3.31.3",
    "@tiptap/extension-code-block": "3.31.3",
    "@tiptap/extension-heading": "3.31.3",
    "@tiptap/extension-horizontal-rule": "3.31.3",
    "@tiptap/extension-italic": "3.31.3",
    "@tiptap/extension-list": "3.31.3",
    "@tiptap/extension-strike": "3.31.3",
    "@tiptap/extension-task-item": "3.31.3",
    "@tiptap/extension-task-list": "3.31.3",
    "@pierre/diffs": "1.7.0-beta.4",
    "@pierre/trees": "1.0.0-beta.6",
    "mdast-util-to-hast": "13.2.1",
    "unbash": "5.0.0",
    "vite": "8.3.7",
    "@vitejs/plugin-react": "6.3.0",
    "tailwindcss": "4.3.5",
    "@tailwindcss/vite": "4.3.5",
    "typescript": "6.0.3",
    "playwright-core": "1.65.0",
    "@types/react": "19.3.0",
    "@types/react-dom": "19.3.0",
    "@types/node": "24.19.2",
    "@rolldown/binding-linux-x64-gnu": "1.2.19",
    "@tailwindcss/oxide-linux-x64-gnu": "4.3.5",
    "lightningcss-linux-x64-gnu": "1.33.0",
    "oxc-transform-react": "0.156.0",
    "@oxc-transform-react/binding-linux-x64-gnu": "0.156.0",
    "@types/culori": "4.0.1",
    "@types/use-sync-external-store": "0.0.6"
  },
  "scriptExceptions": {
    "lightningcss@1.33.0": [
      "prepare"
    ],
    "enhanced-resolve@5.26.1": [
      "prepare"
    ],
    "dompurify@3.4.18": [
      "prepare"
    ],
    "katex@0.18.10": [
      "prepare"
    ],
    "inline-style-parser@0.2.7": [
      "prepare"
    ],
    "style-to-js@1.1.21": [
      "prepare"
    ],
    "style-to-object@1.0.14": [
      "prepare"
    ],
    "culori@4.0.2": [
      "prepare"
    ],
    "entities@4.5.0": [
      "prepare"
    ],
    "isbot@5.2.3": [
      "prepare"
    ],
    "orderedmap@2.1.1": [
      "prepare"
    ],
    "prosemirror-changeset@2.4.6": [
      "prepare"
    ],
    "prosemirror-commands@1.7.2": [
      "prepare"
    ],
    "prosemirror-dropcursor@1.8.4": [
      "prepare"
    ],
    "prosemirror-gapcursor@1.4.1": [
      "prepare"
    ],
    "prosemirror-history@1.5.1": [
      "prepare"
    ],
    "prosemirror-inputrules@1.6.0": [
      "prepare"
    ],
    "prosemirror-keymap@1.2.3": [
      "prepare"
    ],
    "prosemirror-model@1.25.13": [
      "prepare"
    ],
    "prosemirror-schema-list@1.6.0": [
      "prepare"
    ],
    "prosemirror-state@1.4.4": [
      "prepare"
    ],
    "prosemirror-transform@1.12.5": [
      "prepare"
    ],
    "prosemirror-view@1.42.9": [
      "prepare"
    ],
    "rope-sequence@1.3.4": [
      "prepare"
    ],
    "w3c-keyname@2.2.8": [
      "prepare"
    ],
    "isbot@5.1.40": [
      "prepare"
    ],
    "preact@11.0.0-beta.0": [
      "prepare"
    ],
    "prosemirror-changeset@2.4.2": [
      "prepare"
    ],
    "prosemirror-dropcursor@1.8.3": [
      "prepare"
    ],
    "prosemirror-history@1.5.0": [
      "prepare"
    ],
    "prosemirror-inputrules@1.5.1": [
      "prepare"
    ],
    "prosemirror-model@1.25.11": [
      "prepare"
    ],
    "prosemirror-schema-list@1.5.1": [
      "prepare"
    ],
    "prosemirror-transform@1.12.1": [
      "prepare"
    ],
    "prosemirror-view@1.42.3": [
      "prepare"
    ],
    "regex-utilities@2.3.0": [
      "prepare"
    ]
  },
  "licenseExceptions": {
    "dompurify@3.4.18": {
      "license": "(MPL-2.0 OR Apache-2.0)",
      "reason": "Для DOMPurify 3.4.18 используется Apache-2.0. Обновление согласовано 04.12.2026."
    },
    "@pierre/diffs@1.7.0-beta.4": {
      "license": "apache-2.0",
      "reason": "та же Apache-2.0 (разрешена), в метаданных записана строчными буквами; HOH-40 22.11"
    },
    "@pierre/highlights@0.5.0": {
      "license": "apache-2.0",
      "reason": "та же Apache-2.0 (разрешена), в метаданных записана строчными буквами; HOH-40 22.11"
    },
    "@pierre/patches@0.0.1": {
      "license": "apache-2.0",
      "reason": "та же Apache-2.0 (разрешена), в метаданных записана строчными буквами; HOH-40 22.11"
    },
    "@pierre/theme@2.0.0": {
      "license": "apache-2.0",
      "reason": "та же Apache-2.0 (разрешена), в метаданных записана строчными буквами; HOH-40 22.11"
    },
    "@pierre/theming@1.0.2": {
      "license": "apache-2.0",
      "reason": "та же Apache-2.0 (разрешена), в метаданных записана строчными буквами; HOH-40 22.11"
    },
    "@pierre/trees@1.0.0-beta.6": {
      "license": "apache-2.0",
      "reason": "та же Apache-2.0 (разрешена), в метаданных записана строчными буквами; HOH-40 22.11"
    }
  }
}
```

Разрешённые лицензии перечислены в licenses; выражение OR допускает выбор разрешённой ветки. MPL-2.0 — lightningcss (build tool), OFL-1.1 — шрифт.

Исключение lightningcss@1.33.0: поле prepare=patch-package в опубликованных метаданных. Это подготовка релиза, при установке tarball из npm не нужна; скрипт НЕ запускается. allowBuilds остаётся {}. preinstall/install/postinstall запрещены без исключений.

## Прямые пакеты

| Пакет | Точная версия | Дата UTC | Лицензия | Зачем / почему не свой код |
|---|---|---|---|---|
| `react` | 19.3.1 | 2026-10-14 | MIT | Компоненты оболочки |
| `react-dom` | 19.3.1 | 2026-10-14 | MIT | DOM-рендер React |
| `@base-ui/react` | 1.9.0 | 2026-10-09 | MIT | Доступные элементы управления для следующих экранов |
| `zustand` | 5.1.0 | 2026-11-06 | MIT | Состояние экранов и история |
| `lucide-react` | 1.71.0 | 2026-11-10 | ISC | Только именованные иконки, tree shaking |
| `class-variance-authority` | 0.7.1 | 2024-11-26 | Apache-2.0 | Варианты компонентов |
| `tailwind-merge` | 3.7.0 | 2026-09-12 | MIT | Слияние классов Tailwind |
| `@fontsource-variable/inter` | 5.3.0 | 2026-07-19 | OFL-1.1 | Локальный Inter Variable |
| `@legendapp/list` | 3.7.2 | 2026-11-07 | MIT | Виртуальная лента |
| `pdfjs-dist` | 6.5.438 | 2026-11-01 | Apache-2.0 | Просмотр PDF, canvas запрещён |
| `uplot` | 1.6.32 | 2025-03-14 | MIT | Временные ряды |
| `@tauri-apps/api` | 2.12.4 | 2026-10-14 | Apache-2.0 OR MIT | Типизированный IPC Tauri |
| `vite` | 8.3.7 | 2026-11-09 | MIT | Локальная сборка статических файлов |
| `@vitejs/plugin-react` | 6.3.0 | 2026-11-09 | MIT | Преобразование TSX для Vite |
| `tailwindcss` | 4.3.5 | 2026-11-06 | MIT | Токены и утилиты CSS |
| `@tailwindcss/vite` | 4.3.5 | 2026-11-06 | MIT | Интеграция Tailwind с Vite |
| `typescript` | 6.0.3 | 2026-04-16 | Apache-2.0 | Проверка типов (JS-реализация) |
| `playwright-core` | 1.65.0 | 2026-11-05 | Apache-2.0 | Снимки установленным Chromium без загрузки браузера |
| `@types/react` | 19.3.0 | 2026-09-09 | MIT | Типы React для tsc, нельзя заменить DOM-типами |
| `@types/react-dom` | 19.3.0 | 2026-09-09 | MIT | Типы ReactDOM для tsc |
| `@types/node` | 24.19.2 | 2026-10-09 | MIT | Типы конфигурации Vite и проверок Node |
| `@rolldown/binding-linux-x64-gnu` | 1.2.19 | 2026-11-11 | MIT | Необходимый бинарный backend Vite, явный Linux x64 glibc пакет при optional=false |
| `@tailwindcss/oxide-linux-x64-gnu` | 4.3.5 | 2026-11-06 | MIT | Сканер Tailwind, явный Linux x64 glibc пакет при optional=false |
| `lightningcss-linux-x64-gnu` | 1.33.0 | 2026-07-20 | MPL-2.0 | CSS backend Vite/Tailwind, явный Linux x64 glibc пакет при optional=false |
| `oxc-transform-react` | 0.156.0 | 2026-10-27 | MIT | Обязательный peer plugin-react 6.3; TSX-преобразование |
| `@oxc-transform-react/binding-linux-x64-gnu` | 0.156.0 | 2026-10-27 | MIT | Backend обязательного TSX peer, явный Linux x64 glibc пакет при optional=false |
| `react-markdown` | 10.1.0 | 2025-03-07 | MIT | Отображение чата как в T3, установка разрешена основателем 20.11.2026 |
| `@pierre/diffs` | 1.7.0-beta.4 | по реестру (supply-check) | по реестру (supply-check) | Интерфейс T3 Code 1 в 1 (HOH-40), версия и патч из lock T3; основатель 22.11 |
| `@pierre/trees` | 1.0.0-beta.6 | по реестру (supply-check) | по реестру (supply-check) | Интерфейс T3 Code 1 в 1 (HOH-40), версия и патч из lock T3; основатель 22.11 |
| `mdast-util-to-hast` | 13.2.1 | по реестру (supply-check) | по реестру (supply-check) | Интерфейс T3 Code 1 в 1 (HOH-40), версия и патч из lock T3; основатель 22.11 |
| `unbash` | 5.0.0 | по реестру (supply-check) | по реестру (supply-check) | Интерфейс T3 Code 1 в 1 (HOH-40), версия и патч из lock T3; основатель 22.11 |
| `@types/culori` | 4.0.1 | по реестру (supply-check) | по реестру (supply-check) | Интерфейс T3 Code 1 в 1 (HOH-40), версия и патч из lock T3; основатель 22.11 |
| `@types/use-sync-external-store` | 0.0.6 | по реестру (supply-check) | по реестру (supply-check) | Интерфейс T3 Code 1 в 1 (HOH-40), версия и патч из lock T3; основатель 22.11 |
| `effect` | 4.1.3 | 2026-11-10 | MIT | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `@effect/atom-react` | 4.1.2 | 2026-11-02 | MIT | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `@tanstack/react-router` | 1.170.10 | по реестру (supply-check) | по реестру (supply-check) | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `@tanstack/react-pacer` | 0.19.4 | по реестру (supply-check) | по реестру (supply-check) | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `@dnd-kit/core` | 6.3.1 | по реестру (supply-check) | по реестру (supply-check) | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `@dnd-kit/sortable` | 10.0.0 | по реестру (supply-check) | по реестру (supply-check) | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `@dnd-kit/modifiers` | 9.0.0 | по реестру (supply-check) | по реестру (supply-check) | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `@dnd-kit/utilities` | 3.2.2 | по реестру (supply-check) | по реестру (supply-check) | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `culori` | 4.0.2 | по реестру (supply-check) | по реестру (supply-check) | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `use-sync-external-store` | 1.6.0 | 2025-10-01 | MIT | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `jsonc-parser` | 2.3.1 | по реестру (supply-check) | по реестру (supply-check) | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `entities` | 4.5.0 | по реестру (supply-check) | по реестру (supply-check) | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `@noble/hashes` | 1.8.0 | по реестру (supply-check) | по реестру (supply-check) | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `@noble/curves` | 1.9.1 | по реестру (supply-check) | по реестру (supply-check) | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `get-east-asian-width` | 1.6.0 | по реестру (supply-check) | по реестру (supply-check) | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `yaml` | 2.9.0 | по реестру (supply-check) | по реестру (supply-check) | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `@daypicker/react` | 10.0.1 | по реестру (supply-check) | по реестру (supply-check) | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `@tiptap/core` | 3.31.3 | 2026-09-04 | MIT | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `@tiptap/react` | 3.31.3 | 2026-09-04 | MIT | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `@tiptap/pm` | 3.31.3 | 2026-09-04 | MIT | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `@tiptap/starter-kit` | 3.31.3 | 2026-09-04 | MIT | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `@tiptap/extension-blockquote` | 3.31.3 | 2026-09-04 | MIT | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `@tiptap/extension-bold` | 3.31.3 | 2026-09-04 | MIT | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `@tiptap/extension-code` | 3.31.3 | 2026-09-04 | MIT | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `@tiptap/extension-code-block` | 3.31.3 | 2026-09-04 | MIT | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `@tiptap/extension-heading` | 3.31.3 | 2026-09-04 | MIT | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `@tiptap/extension-horizontal-rule` | 3.31.3 | 2026-09-04 | MIT | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `@tiptap/extension-italic` | 3.31.3 | 2026-09-04 | MIT | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `@tiptap/extension-list` | 3.31.3 | 2026-09-04 | MIT | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `@tiptap/extension-strike` | 3.31.3 | 2026-09-04 | MIT | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `@tiptap/extension-task-item` | 3.31.3 | 2026-09-04 | MIT | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `@tiptap/extension-task-list` | 3.31.3 | 2026-09-04 | MIT | Интерфейс T3 Code 1 в 1 (HOH-40), версия из lock T3; основатель 22.11 19:03/19:13/19:16 |
| `unified` | 11.0.5 | 2024-06-19 | MIT | Отображение чата как в T3, установка разрешена основателем 20.11.2026 |
| `remark-parse` | 11.0.0 | 2023-09-18 | MIT | Отображение чата как в T3, установка разрешена основателем 20.11.2026 |
| `remark-gfm` | 4.0.1 | 2025-02-10 | MIT | Отображение чата как в T3, установка разрешена основателем 20.11.2026 |
| `remark-math` | 6.0.0 | 2023-09-19 | MIT | Отображение чата как в T3, установка разрешена основателем 20.11.2026 |
| `micromark-extension-llm-math` | 3.1.0 | 2024-11-24 | MIT | Отображение чата как в T3, установка разрешена основателем 20.11.2026 |
| `remark-breaks` | 4.0.0 | 2023-09-22 | MIT | Отображение чата как в T3, установка разрешена основателем 20.11.2026 |
| `remark-rehype` | 11.1.2 | 2025-04-02 | MIT | Отображение чата как в T3, установка разрешена основателем 20.11.2026 |
| `rehype-raw` | 7.0.0 | 2023-08-26 | MIT | Отображение чата как в T3, установка разрешена основателем 20.11.2026 |
| `rehype-sanitize` | 6.0.0 | 2023-08-26 | MIT | Отображение чата как в T3, установка разрешена основателем 20.11.2026 |
| `vfile` | 6.0.3 | 2024-08-27 | MIT | Отображение чата как в T3, установка разрешена основателем 20.11.2026 |
| `hast-util-to-jsx-runtime` | 2.3.6 | 2025-03-05 | MIT | Отображение чата как в T3, установка разрешена основателем 20.11.2026 |
| `hast-util-to-html` | 9.0.5 | 2025-02-19 | MIT | Отображение чата как в T3, установка разрешена основателем 20.11.2026 |
| `html-url-attributes` | 3.0.1 | 2024-09-27 | MIT | Отображение чата как в T3, установка разрешена основателем 20.11.2026 |
| `mdast-util-from-markdown` | 2.0.3 | 2026-02-21 | MIT | Отображение чата как в T3, установка разрешена основателем 20.11.2026 |
| `micromark-util-combine-extensions` | 2.0.1 | 2024-11-12 | MIT | Отображение чата как в T3, установка разрешена основателем 20.11.2026 |
| `micromark-util-types` | 2.0.2 | 2025-02-27 | MIT | Отображение чата как в T3, установка разрешена основателем 20.11.2026 |
| `micromark-util-character` | 2.1.1 | 2024-11-12 | MIT | Отображение чата как в T3, установка разрешена основателем 20.11.2026 |
| `micromark-util-decode-string` | 2.0.1 | 2024-11-12 | MIT | Отображение чата как в T3, установка разрешена основателем 20.11.2026 |
| `micromark-extension-directive` | 4.0.0 | 2025-02-27 | MIT | Отображение чата как в T3, установка разрешена основателем 20.11.2026 |
| `mdast-util-directive` | 3.1.0 | 2025-01-22 | MIT | Отображение чата как в T3, установка разрешена основателем 20.11.2026 |
| `property-information` | 7.2.0 | 2026-06-01 | MIT | Отображение чата как в T3, установка разрешена основателем 20.11.2026 |
| `@types/hast` | 3.0.5 | 2026-07-09 | MIT | Отображение чата как в T3, установка разрешена основателем 20.11.2026 |
| `@types/mdast` | 4.0.4 | 2024-05-14 | MIT | Отображение чата как в T3, установка разрешена основателем 20.11.2026 |
| `katex` | 0.18.10 | 2026-09-30 | MIT | Отображение чата как в T3, установка разрешена основателем 20.11.2026 |
| `dompurify` | 3.4.18 | 2026-11-14 | (MPL-2.0 OR Apache-2.0) | Очистка разметки чата. Исправление GHSA-qm7q-q8h9-jg8q согласовано 04.12.2026 |
| `pele` | 1.8.0 | 2026-10-20 | MIT | Отображение чата как в T3, установка разрешена основателем 20.11.2026 |

Исключение enhanced-resolve@5.26.1: prepare=husky — подготовка checkout для разработчика upstream; при установке tarball не нужен и никогда не запускается. Исключения только для присутствия поля prepare, не для выполнения скриптов.

prepare не выполняется при установке из реестра; установка с ignore-scripts (решение CEO 20.11.2026). Исключения prepare: `dompurify@3.4.18`, `katex@0.18.10`, `inline-style-parser@0.2.7`, `style-to-js@1.1.21`, `style-to-object@1.0.14`.

Для `dompurify@3.4.18` применяется Apache-2.0 из двойной лицензии `(MPL-2.0 OR Apache-2.0)`. Разрешение на эту версию и установку с отключённым `prepare` подтверждено 04.12.2026.

Шрифт окна (не npm-пакет): Inter Regular, Medium и SemiBold, woff, урезаны до латиницы и кириллицы, лежат в `ui/src/assets/fonts/` и подключаются из `ui/src/styles/tokens.css`; источник — Inter 4 из `~/.local/share/fonts/Inter`, лицензия SIL OFL 1.1, текст — `ui/src/assets/fonts/LICENSE-Inter.txt`. Пакет `@fontsource-variable/inter` остаётся в списке выше, но окно его больше не подключает.

## Изменения

- marked удалён: отображение чата перешло на конвейер T3, решение CEO 20.11.2026.

## Rust оболочки

Это отдельный workspace, без зависимостей на crates движка и без плагинов Tauri. Корневой Cargo.toml и Cargo.lock не меняются этой работой.

| Crate | Версия | Features | Зачем |
|---|---|---|---|
| tauri | =2.12.5 | default-features=false; wry, x11, custom-protocol | Системное окно и встроенные статические файлы; без сети, updater, tray, devtools, dynamic-acl |
| tauri-build | =2.7.4 | default-features=false; config-json | Конфигурация JSON и явный пустой список команд; версии tauri-build идут по собственной линии, 2.12.x у него нет |
| webkit2gtk | =2.0.2 | default-features=false; v2_40 | Нативный сигнал заголовка для независимой CSS-пробы и три C-getter runtime-версии WebKitGTK; не JS-команда |

417 сторонних crates в Cargo.lock (418 записей с самим hoh-desktop). Сборка только для Linux. Обычный cargo fetch запускался с --target x86_64-unknown-linux-gnu; из-за сбоев DNS/TLS недостающие архивы восстановлены по отдельной блокировке с проверкой SHA256. В кэше теперь все 417 архивов, включая другие цели; их наличие в кэше не означает установку или сборку для этих целей. Контрольные суммы локально повторно используемых архивов сверяются с отдельным Cargo.lock; общий CARGO_HOME только читается, сборка использует собственный CARGO_HOME. Rust build.rs и proc-macro технически не выключаются; сборка с --locked --offline и seccomp-запретом IPv4/IPv6. cargo-deny пока не установлен: проверки его advisories/licenses/sources не выдаются за выполненные.

## Зафиксированный отказ npm audit

2026-11-18 live pnpm audit: picomatch 4.0.7, high, GHSA-fc5q-39xc-vjpf (ReDoS через repeated extglobs). Он приходит через Vite 8.3.7 и tinyglobby. Ответ registry: vulnerable_versions <=4.0.7, patched_versions=null, patched_versions_unpublished=true. В метаданных picomatch latest=4.0.7. Отчёт: pnpm-audit.json, привязан к SHA256 блокировки. Gate правильно красный. Уязвимость не игнорируется; npm-архивы и node_modules этим заданием не получены. Для продолжения нужен исправленный пакет с выдержкой 7 дней либо новое решение по зависимостям.

Число в текущей npm-блокировке: 65 (29 прямых, 36 транзитивных), без optional. Полные зафиксированные метаданные выбранных версий: npm-lock-metadata.json. Оба поля prepare — отличие от утверждения в docs/window.md об одном fsevents-скрипте; ни одно из них не выполняется.

Итог получения Rust: 153 архива скачано с crates.io, 264 повторно использовано из общего read-only кэша после сверки SHA256. В Cargo.lock 417 сторонних crates + запись приложения. Восстановление DNS использовало адреса static.crates.io, полученные системным resolver; TLS-проверка сертификата оставалась включена. Скрипт восстановления: apps/hoh-desktop/scripts/fetch-locked.py (2 загрузки одновременно).

Проверка native minimumReleaseAge в pnpm 12.21.0: scripts/tests/ui-supply/native-age.py; усиленный порог 100800 минут, react@19.3.1, только offline lockfile resolve без архивов. Получен ERR_PNPM_NO_MATURE_MATCHING_VERSION с явным указанием minimumReleaseAge cutoff. Основные 17 fixtures отдельно проверяют нашу политику 10080 минут и каждый требуемый отказ.

Среда сборки окна: Node 22.23.1 (`/home/save/.nvm/versions/node/v22.23.1`, уже стоял, новых установок нет), pnpm 12.21.0. Причина: `engines` у pdfjs-dist@6.5.438 и commander@15.1.0 требуют Node не ниже 22; решение ведущего 20.11.2026. PATH задаёт `ui/scripts/build-env.allow`.

На этой машине Cargo распаковал 272 Linux-crates, остальные архивы остались только в кэше. Для независимой пробы используются те же Tauri capabilities/CSP и те же исходники probe, что в будущей производственной сборке, но frontendDist временно заменён на authored probe-dist, без React/Vite. Это не заменяет заблокированные npm build/snapshot.

Разрешённые лицензии Rust в deny.toml — подмножество общей licenses-политики выше: `MIT`, `Apache-2.0`, `Apache-2.0 WITH LLVM-exception`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `Unicode-3.0`, `Zlib`, `MPL-2.0`, `CC0-1.0`, `OFL-1.1`. Supply gate проверяет это соответствие даже без cargo-deny; проверка лицензий самих Rust-crates пропущена до установки cargo-deny. Unicode-3.0, Zlib и Apache-2.0 WITH LLVM-exception добавлены для Rust-дерева.

Исключение culori@4.0.2 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

Исключение entities@4.5.0 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

Исключение isbot@5.2.3 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

Исключение orderedmap@2.1.1 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

Исключение prosemirror-changeset@2.4.6 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

Исключение prosemirror-commands@1.7.2 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

Исключение prosemirror-dropcursor@1.8.4 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

Исключение prosemirror-gapcursor@1.4.1 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

Исключение prosemirror-history@1.5.1 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

Исключение prosemirror-inputrules@1.6.0 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

Исключение prosemirror-keymap@1.2.3 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

Исключение prosemirror-model@1.25.13 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

Исключение prosemirror-schema-list@1.6.0 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

Исключение prosemirror-state@1.4.4 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

Исключение prosemirror-transform@1.12.5 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

Исключение prosemirror-view@1.42.9 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

Исключение rope-sequence@1.3.4 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

Исключение rope-sequence@1.3.4 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

Исключение w3c-keyname@2.2.8 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

Unlicense разрешена постоянно (решение CEO 22.11.2026 19:24): отказ от прав в пользу общественного достояния, условий меньше, чем у MIT. Первый пакет — isbot@5.2.3 (зависимость @tanstack/react-router, HOH-40).

Исключение isbot@5.1.40 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

Исключение preact@11.0.0-beta.0 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

Исключение prosemirror-changeset@2.4.2 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

Исключение prosemirror-dropcursor@1.8.3 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

Исключение prosemirror-history@1.5.0 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

Исключение prosemirror-inputrules@1.5.1 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

Исключение prosemirror-model@1.25.11 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

Исключение prosemirror-schema-list@1.5.1 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

Исключение prosemirror-transform@1.12.1 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

Исключение prosemirror-view@1.42.3 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

Исключение regex-utilities@2.3.0 (HOH-40, 22.11): поле prepare в опубликованных метаданных — подготовка релиза; при установке tarball из npm с --ignore-scripts не запускается. preinstall/install/postinstall по-прежнему запрещены.

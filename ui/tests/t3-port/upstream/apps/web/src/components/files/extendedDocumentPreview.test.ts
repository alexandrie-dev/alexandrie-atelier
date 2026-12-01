// Ported from T3 Code 803f21f6a5211dd83ca26e02f7382a2396338bee, apps/web/src/components/files/FilePreviewPanel.test.ts (MIT).
import { describe, expect, it } from "vite-plus/test";

import { openNotebook, openRtf } from "~/components/files/extendedDocumentPreview";

describe("document preview contents", () => {
  const bytes = (text: string) => new TextEncoder().encode(text).buffer;

  it.each([
    ["control symbols", String.raw`{\rtf1 Jean\_Luc\-X\~Y}`, "Jean\u2011Luc\u00adX\u00a0Y"],
    [
      "named spaces, joiners and direction marks",
      String.raw`{\rtf1 A\tab B\emspace C\enspace D\qmspace E\zwj F\zwnj G\zwbo H\ltrmark I\rtlmark J}`,
      "A\tB\u2003C\u2002D\u2005E\u200dF\u200cG\u200bH\u200eI\u200fJ",
    ],
    ["a Unicode fallback", String.raw`{\rtf1 Jean\u8209\_Luc}`, "Jean\u2011Luc"],
  ])("keeps the text of %s", (_name, source, expected) => {
    const result = openRtf(bytes(source));
    if (result.type !== "document") throw new Error("Expected document");
    expect(result.pages[0]!.html.replaceAll(/<[^>]*>/g, "")).toBe(expected);
  });

  it.each(["?", String.raw`\'3f`, String.raw`\\`])(
    "consumes skipped rich text Unicode fallback %s",
    (fallback) => {
      const result = openRtf(bytes(String.raw`{\rtf1{\*\unknown\u945` + fallback + "}Hello}"));
      if (result.type !== "document") throw new Error("Expected document");
      expect(result.pages[0]!.html).toBe("<p>Hello</p>");
    },
  );

  it("decodes rich text formatting and Unicode without showing hidden destinations", () => {
    const result = openRtf(
      bytes(
        String.raw`{\rtf1\ansi{\fonttbl{\f0 Hidden font;}}Hello \b bold\b0\par Unicode: \u945?{\*\unknown hidden\_\emspace\zwj}{\field{\*\fldinst HYPERLINK "https://example.com"}{\fldrslt visible}}}`,
      ),
    );
    expect(result.type).toBe("document");
    if (result.type !== "document") throw new Error("Expected document");
    const html = result.pages[0]!.html;
    expect(html.replaceAll(/<[^>]*>/g, "")).toBe("Hello boldUnicode: αvisible");
    expect(html).toContain("<strong>");
    expect(html).not.toContain("https:");
  });

  it("treats a backslash before a line break as a paragraph break, as TextEdit writes them", () => {
    const html = (rtf: string) => {
      const result = openRtf(bytes(rtf));
      if (result.type !== "document") throw new Error("Expected document");
      return result.pages.map((page) => page.html);
    };
    const textEdit = String.raw`{\rtf1\ansi{\fonttbl\f0\fswiss Helvetica;}
\pard\f0\fs24 \cf0 First\
Second\
\
Third}`;
    const expected = html(
      String.raw`{\rtf1\ansi{\fonttbl\f0\fswiss Helvetica;}\pard\f0\fs24 \cf0 First\par Second\par \par Third}`,
    );
    expect(html(textEdit)).toEqual(expected);
    expect(html(textEdit.replaceAll("\n", "\r\n"))).toEqual(expected);
  });

  it("preserves rich text page breaks and formatting without splitting hidden destinations", () => {
    const result = openRtf(
      bytes(String.raw`{\rtf1\b First\page Second\b0{\*\unknown \page hidden}\page Third\page}`),
    );
    if (result.type !== "document") throw new Error("Expected document");
    expect(result.navigation).toBe("page");
    expect(result.pages.map((page) => page.html)).toEqual([
      "<p><strong>First</strong></p>",
      "<p><strong>Second</strong></p>",
      "<p>Third</p>",
    ]);
    expect(() => openRtf(bytes(String.raw`{\rtf1 ` + String.raw`\page`.repeat(501) + "}"))).toThrow(
      expect.objectContaining({ code: "rtf-too-many-pages" }),
    );
  });

  it("decodes declared rich text code pages for raw bytes and escaped byte runs", () => {
    const input = new TextEncoder().encode(
      String.raw`{\rtf1\ansi\ansicpg1251 A \'c0\par\ansicpg932\'82\'a0}`,
    );
    input[input.indexOf(65)] = 0xc0;
    const result = openRtf(input.buffer);
    if (result.type !== "document") throw new Error("Expected document");
    expect(result.pages[0]!.html).toBe("<p>А А<br>あ</p>");
    expect(() => openRtf(bytes(String.raw`{\rtf1\ansicpg99999 text}`))).toThrow(
      expect.objectContaining({ code: "rtf-code-page" }),
    );
  });

  it("reads saved notebook cells, plain outputs and tracebacks without executing code", () => {
    const result = openNotebook(
      bytes(
        JSON.stringify({
          nbformat: 4,
          metadata: { language_info: { name: "python" } },
          cells: [
            { cell_type: "markdown", source: ["# Results"] },
            {
              cell_type: "code",
              source: ["print(42)"],
              outputs: [
                { output_type: "stream", text: ["\n  "] },
                { output_type: "display_data", data: {} },
                { data: { "text/html": [""] } },
                // Empty saved HTML uses the plain-text fallback.
                { data: { "text/html": [], "text/plain": "array fallback" } },
                { data: { "text/html": "", "text/plain": "string fallback" } },
                { data: { "text/html": "  ", "text/plain": "space fallback" } },
                { output_type: "stream", text: ["42\n"] },
              ],
            },
          ],
        }),
      ),
    );
    expect(result).toEqual({
      type: "notebook",
      language: "python",
      cells: [
        { kind: "markdown", source: "# Results", outputs: [] },
        {
          kind: "code",
          source: "print(42)",
          outputs: [
            { kind: "text", text: "array fallback" },
            { kind: "text", text: "string fallback" },
            { kind: "text", text: "space fallback" },
            { kind: "text", text: "42\n" },
          ],
        },
      ],
    });
    // IPython traceback frames can omit trailing newlines or place ANSI resets after them.
    const failed = openNotebook(
      bytes(
        JSON.stringify({
          nbformat: 4,
          cells: [
            {
              cell_type: "code",
              source: "fail()",
              outputs: [
                {
                  output_type: "error",
                  traceback: [
                    "-----",
                    "ValueError    Traceback (most recent call last)",
                    "Cell In[1], line 4\n----> 4 fail()\n",
                    "Cell In[1], line 2, in fail()\n----> 2     raise ValueError()\n",
                    "ValueError: preview proof",
                  ],
                },
                {
                  output_type: "error",
                  traceback: [
                    "Traceback (most recent call last):\n",
                    "  Cell In[2], line 5\n    fail()\n",
                    "ValueError: preview proof\n",
                  ],
                },
                {
                  output_type: "error",
                  traceback: [
                    "\u001b[31mTraceback (most recent call last):\n\u001b[0m",
                    "\u001b[38:2::255:0:0mCell In[3], line 1\n----> 1 fail()\n\u001b[0m\u001b[39m",
                    "\u001b[31mValueError: preview proof\u001b[0m",
                    "final entry",
                  ],
                },
              ],
            },
          ],
        }),
      ),
    );
    if (failed.type !== "notebook") throw new Error("Expected notebook");
    expect(failed.cells[0]!.outputs).toEqual([
      {
        kind: "text",
        text: "-----\nValueError    Traceback (most recent call last)\nCell In[1], line 4\n----> 4 fail()\nCell In[1], line 2, in fail()\n----> 2     raise ValueError()\nValueError: preview proof",
      },
      {
        kind: "text",
        text: "Traceback (most recent call last):\n  Cell In[2], line 5\n    fail()\nValueError: preview proof\n",
      },
      {
        kind: "text",
        text: "Traceback (most recent call last):\nCell In[3], line 1\n----> 1 fail()\nValueError: preview proof\nfinal entry",
      },
    ]);
    expect(() => openNotebook(bytes('{"nbformat":3,"cells":[]}'))).toThrow(
      expect.objectContaining({ code: "notebook-unsupported" }),
    );
    expect(() =>
      openNotebook(
        bytes(JSON.stringify({ nbformat: 4, cells: Array.from({ length: 501 }, () => ({})) })),
      ),
    ).toThrow(expect.objectContaining({ code: "notebook-unsupported" }));
  });
});

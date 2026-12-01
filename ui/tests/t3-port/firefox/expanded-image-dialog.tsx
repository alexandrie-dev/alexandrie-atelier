// Exercises the matching T3 Code scenario at 803f21f6a5211dd83ca26e02f7382a2396338bee (MIT).
// Upstream: apps/web/src/components/chat/ExpandedImageDialog.browser.test.tsx
import "../browser/components/chat/timeline-fixture.css";
import { useState } from "react";
import { createRoot } from "react-dom/client";
import { ExpandedImageDialog } from "~/components/chat/ExpandedImageDialog";
import { initializeI18n } from "~/i18n/initializeI18n";

const pixel =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";

initializeI18n(() => {});

function PreviewFixture() {
  const [open, setOpen] = useState(false);
  return (
    <>
      <button id="opener" type="button" onClick={(event) => {
        event.currentTarget.dataset.openerTrusted = String(event.isTrusted);
        event.currentTarget.dataset.openerFocusVisible = String(
          event.currentTarget.matches(":focus-visible"),
        );
        setOpen(true);
      }}>
        Open preview
      </button>
      {open && (
        <ExpandedImageDialog
          preview={{ images: [{ src: pixel, name: "shot.png" }], index: 0 }}
          onClose={() => setOpen(false)}
        />
      )}
    </>
  );
}

document.addEventListener("keydown", (event) => {
  if (event.key === "Escape") {
    document.documentElement.dataset.escapeTrusted = String(event.isTrusted);
  }
}, { capture: true });

createRoot(document.getElementById("fixture")!).render(<PreviewFixture />);

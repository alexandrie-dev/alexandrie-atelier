import type { ComponentProps, ReactNode } from "react";

import { cn } from "../../lib/utils";

// A row can render nothing and later acquire content. Keep the sibling divider
// selector independent of :has(), which makes WebKit restyle unrelated popups.
function trackSectionContent(heading: HTMLDivElement | null) {
  const section = heading?.parentElement;
  if (!section) return;
  const update = () => {
    section.toggleAttribute("data-thread-details-filled", !section.lastElementChild?.matches("div:empty"));
  };
  update();
  const observer = new MutationObserver(update);
  observer.observe(section, { childList: true, subtree: true, characterData: true });
  return () => observer.disconnect();
}

export function ThreadDetailsSection({
  headingId,
  title,
  actions,
  separated = true,
  showHeading = true,
  children,
  ...props
}: Omit<ComponentProps<"section">, "className" | "style" | "title" | "aria-labelledby"> & {
  headingId: string;
  title: string;
  actions?: ReactNode;
  separated?: boolean;
  showHeading?: boolean;
}) {
  return (
    <section
      {...props}
      aria-labelledby={showHeading ? headingId : undefined}
      aria-label={showHeading ? undefined : title}
      className={cn(
        "px-2 pt-2 pb-2.5 has-[>div:last-child:empty]:hidden",
        separated && "border-border/65 [[data-thread-details-filled]~&]:border-t",
      )}
    >
      <div
        ref={trackSectionContent}
        className={cn(
          "mb-1 flex min-h-8 min-w-0 items-center justify-between gap-2 px-2.5",
          !showHeading && "hidden",
        )}
      >
        <h3
          id={headingId}
          className="min-w-0 truncate text-2xs font-medium text-muted-foreground select-none"
        >
          {title}
        </h3>
        {actions ? <div className="flex shrink-0 items-center gap-1">{actions}</div> : null}
      </div>
      {children}
    </section>
  );
}

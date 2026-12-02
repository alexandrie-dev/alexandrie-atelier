import React from "react";
import { createRoot } from "react-dom/client";
import { SubagentTooltipContent } from "../src/t3/base/web/components/chat/SubagentTooltipContent";
import { revealSubagentWorkItem } from "../src/t3-entry/subagentWorkNavigation";

const report = Array.from({ length: 720 }, (_, index) => `Report section ${index + 1}: ${"synthetic evidence ".repeat(4)}`).join("\n")
  + "\nFINAL CONCLUSION: synthetic fixture confirms the requested work is complete.";

function Fixture() {
  const [expanded, setExpanded] = React.useState(false);
  const openWork = () => {
    const target = revealSubagentWorkItem("source-agent-call");
    if (target) setExpanded(true);
  };
  return (
    <main className="space-y-4 p-8">
      <section role="dialog" aria-label="Agent details">
        <SubagentTooltipContent
          title="Synthetic research agent"
          model={null}
          providerInstanceId={"fixture-provider" as never}
          origin="provider_native"
          driver="claudeAgent"
          status="completed"
          result={report}
          progress={null}
          onOpenWork={openWork}
        />
      </section>
      <div
        data-v2-item-id="source-agent-call"
        role="button"
        tabIndex={0}
        aria-label="Synthetic Agent work"
        aria-expanded={expanded}
        onClick={() => setExpanded((value) => !value)}
        onKeyDown={(event) => {
          if (event.key === "Enter" || event.key === " ") {
            event.preventDefault();
            setExpanded((value) => !value);
          }
        }}
      >
        <p>Source agent work block</p>
        {expanded ? <pre>{report}</pre> : null}
      </div>
    </main>
  );
}

createRoot(document.getElementById("root")!).render(<Fixture />);

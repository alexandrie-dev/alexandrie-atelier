import "./chat-control-styles.css";
import { expect, it, vi } from "vite-plus/test";

import { ThreadDetailsSection } from "~/components/chat/ThreadDetailsSection";
import { InputGroupAddon } from "~/components/ui/input-group";
import { render } from "../../render";

it("dims ordinary addon icons and preserves button and explicitly styled icons", async () => {
  const addon = (button: boolean) => <InputGroupAddon>
    <span><svg aria-label="Ordinary" /></span>
    <svg aria-label="Explicit" className="opacity-50" />
    {button && <button type="button">Action</button>}
  </InputGroupAddon>;
  await using screen = await render(addon(false));
  const opacity = () => [...screen.container.querySelectorAll("svg")].map(icon => getComputedStyle(icon).opacity);
  expect(opacity()).toEqual(["0.8", "0.5"]);
  await screen.rerender(addon(true));
  expect(opacity()).toEqual(["1", "0.5"]);
  await screen.rerender(addon(false));
  expect(opacity()).toEqual(["0.8", "0.5"]);
});

it("adds a divider only after a populated section, including rows that appear later", async () => {
  const details = (content?: string) => <>
    <ThreadDetailsSection headingId="one" title="One"><div>{content}</div></ThreadDetailsSection>
    <ThreadDetailsSection headingId="two" title="Two"><div /></ThreadDetailsSection>
    <ThreadDetailsSection headingId="three" title="Three"><div>Review</div></ThreadDetailsSection>
    <ThreadDetailsSection headingId="four" title="Four" separated={false}><div>Usage</div></ThreadDetailsSection>
  </>;
  await using screen = await render(details());
  const [first, , third, fourth] = screen.container.querySelectorAll("section");
  expect(getComputedStyle(first!).display).toBe("none");
  expect(getComputedStyle(third!).borderTopWidth).toBe("0px");
  await screen.rerender(details("Active"));
  await vi.waitFor(() => expect(getComputedStyle(third!).borderTopWidth).toBe("1px"));
  expect(getComputedStyle(fourth!).borderTopWidth).toBe("0px");
  await screen.rerender(details());
  await vi.waitFor(() => expect(getComputedStyle(third!).borderTopWidth).toBe("0px"));
});

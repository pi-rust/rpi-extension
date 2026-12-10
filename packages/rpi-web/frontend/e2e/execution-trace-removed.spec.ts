import { expect, test } from "@playwright/test";
import { A, MockHost, ready } from "./execution-trace-removal-harness";

test("the workspace has no execution trace entry or panel", async ({ page }) => {
  const host = new MockHost(page);
  await host.install();
  await page.goto(`/?session=${A}`, { waitUntil: "domcontentloaded" });
  await ready(page, host, A);

  await expect(page.getByTestId("execution-trace")).toHaveCount(0);
  await expect(page.locator(".execution-trace")).toHaveCount(0);
  await expect(
    page.getByRole("button", { name: "Execution trace", exact: true }),
  ).toHaveCount(0);
  await expect(
    page.getByRole("button", { name: "执行轨迹", exact: true }),
  ).toHaveCount(0);
  await expect(page.getByText("Execution trace", { exact: true })).toHaveCount(0);
  await expect(page.getByText("执行轨迹", { exact: true })).toHaveCount(0);
});

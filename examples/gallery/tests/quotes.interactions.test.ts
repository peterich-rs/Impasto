import { assert, fire, screen, test } from "impasto:test";
import "../src/quotes.tsx";

async function shown(...labels: string[]) {
  const visible = new Set((await screen.nodes()).map(node => node.label));
  for (const label of labels) assert.ok(visible.has(label), `Missing ${label} in ${JSON.stringify([...visible])}`);
}

async function absent(label: string) {
  assert.equal((await screen.nodes("", label)).length, 0, `Unexpected ${label}`);
}

async function click(label: string) {
  const matches = await screen.nodes("button", label);
  const nodes = matches.length ? matches : await screen.nodes("", label);
  assert.ok(nodes.length, `No accessible node for ${label}`);
  await fire.click(nodes[0].id);
  await screen.advanceFrames(24);
}

/** Buttons whose label carries data (position rows) are found by prefix. */
async function buttonStartingWith(prefix: string) {
  const nodes = (await screen.nodes("button")).filter(node => node.label.startsWith(prefix));
  assert.ok(nodes.length, `No button starting with ${prefix}`);
  return nodes[0].id;
}

test("markets opens details and returns without leaving a detail behind", async () => {
  await screen.viewport(430, 932);
  await screen.advanceFrames(8);
  await shown("综合指数", "全部", "上涨", "下跌", "活跃", "腾讯控股", "行情", "账户", "设置");
  await absent("自选");

  await click("综合指数");
  await shown("HSI", "科技", "消费", "工业");
  await click("综合指数");
  await absent("科技");

  for (const filter of ["上涨", "下跌", "活跃", "全部"]) await click(filter);
  await click("腾讯控股");
  await screen.advanceFrames(100);
  await shown("分时", "盘口", "买入", "卖出");
  await absent("账户");

  await click("返回");
  await screen.advanceFrames(80);
  await shown("综合指数");
});

test("tabs switch the root page and hide the capsule on pushed pages", async () => {
  await screen.viewport(430, 932);
  await screen.advanceFrames(8);
  await click("账户");
  await shown("总资产", "可用资金", "持仓市值", "累计盈亏", "成本价", "仓位", "今日盈亏", "00700");
  await absent("综合指数");
  await click("设置");
  await shown("涨跌配色", "行情速度", "语言", "重置模拟账户");
  await absent("总资产");
  await click("行情");
  await shown("综合指数");
  await click("搜索");
  await shown("热门");
  await absent("行情");
  await click("返回");
  await screen.advanceFrames(80);
  await shown("综合指数", "行情");
});

test("a position row survives market updates and opens the matching detail", async () => {
  await screen.viewport(430, 932);
  await screen.advanceFrames(8);
  await click("账户");
  const row = await buttonStartingWith("NVDA");
  await screen.advanceFrames(60);
  assert.equal(await buttonStartingWith("NVDA"), row);
  await fire.click(row);
  await screen.advanceFrames(24);
  await screen.advanceFrames(60);
  await shown("返回");
  await click("返回");
  await screen.advanceFrames(80);
  await shown("总资产");
});

test("selects across paragraphs in the rich text demo", async () => {
  await screen.viewport(430, 1200);
  await screen.advanceFrames(8);
  await click("设置");
  await click("富文本选区");
  await shown("富文本选区");

  const text = await screen.nodes();
  const first = text.find(node => node.label.startsWith("报价更新后会显示"));
  const second = text.find(node => node.label.startsWith("选区可以跨过标签"));
  assert.ok(first && second, JSON.stringify(text.map(node => node.label)));
  const start = screen.rect(first.id);
  const end = screen.rect(second.id);
  assert.ok(start && end);
  await fire.pointer("down", { x: start.x + 8, y: start.y + 8 });
  await fire.pointer("move", { x: end.x + 150, y: end.y + 8 });
  await fire.pointer("up", { x: end.x + 150, y: end.y + 8 });
  await screen.byRole("button", { name: "复制" });
  await click("清除");
  await absent("复制");
  await click("返回");
  await screen.advanceFrames(40);
});

test("markets tab and account close-position dialog work end to end", async () => {
  await screen.viewport(430, 932);
  await screen.advanceFrames(8);
  await click("行情");
  await shown("综合指数", "腾讯控股", "行情");

  await click("账户");
  await shown("总资产", "00700");
  await click("平仓 00700");
  await shown("确认平仓", "取消");
  await click("取消");
  await absent("确认平仓");

  await click("设置");
  await click("浅色");
  await click("深色");
  await click("行情");
  await shown("综合指数");

  for (const filter of ["上涨", "下跌"]) {
    await click(filter);
    await screen.advanceFrames(60);
    const listButtons = (await screen.nodes("button")).filter((node) => {
      const r = screen.rect(node.id);
      return r !== null && r.height >= 70 && r.height <= 74 && r.y >= 90 && r.y < 220;
    });
    assert.ok(listButtons.length > 0, `top row missing after live ticks on ${filter}`);
    const topY = Math.min(...listButtons.map((node) => screen.rect(node.id)!.y));
    assert.ok(topY < 130, `list drifted downward on ${filter}: top row y=${topY}`);
  }
  await click("全部");
});

test("desktop split view aligns bottom tab pill with right trade buttons and pans chart without vertical scroll", async () => {
  await screen.viewport(1280, 800);
  await screen.advanceFrames(24);
  await shown("行情", "账户", "设置", "卖出", "买入", "1D");
  await absent("自选");

  const marketsTab = await screen.byRole("tab", { name: "行情" });
  const settingsTab = await screen.byRole("tab", { name: "设置" });
  const sellBtn = await screen.byRole("button", { name: "卖出" });
  const buyBtn = await screen.byRole("button", { name: "买入" });
  const tabRect = screen.rect(marketsTab);
  const settingsRect = screen.rect(settingsTab);
  const sellRect = screen.rect(sellBtn);
  const buyRect = screen.rect(buyBtn);
  assert.ok(tabRect && settingsRect && sellRect && buyRect);
  assert.equal(Math.round(tabRect.height), Math.round(sellRect.height), `tab h=${tabRect.height} vs sell h=${sellRect.height}`);
  assert.ok(
    Math.abs(tabRect.y - sellRect.y) <= 1,
    `bottom nav tab y=${tabRect.y} should align with sell button y=${sellRect.y}`,
  );
  assert.ok(
    Math.abs(sellRect.y - buyRect.y) <= 1,
    `sell y=${sellRect.y} should align with buy y=${buyRect.y}`,
  );
  const pillCenter = (tabRect.x + settingsRect.x + settingsRect.width) / 2;
  assert.ok(
    Math.abs(pillCenter - 140) <= 3,
    `desktop tab pill should be centered in 280px left rail: center=${pillCenter}`,
  );

  // Switch to 1D candlestick chart and send small horizontal trackpad wheel deltas with minor vertical noise.
  await click("1D");
  await screen.advanceFrames(16);
  const chartNode = await screen.byLabel("00700.HK 走势图");
  const periodBtn = await screen.byRole("tab", { name: "1D" });
  const periodBefore = screen.rect(periodBtn);
  assert.ok(periodBefore);

  for (let step = 0; step < 8; step++) {
    await fire.wheel(chartNode, -1.8, 0.5);
  }
  await screen.advanceFrames(20);
  const periodAfter = screen.rect(periodBtn);
  assert.ok(periodAfter);
  assert.ok(
    Math.abs(periodAfter.y - periodBefore.y) < 1,
    `horizontal chart wheel should not scroll page vertically: before=${periodBefore.y}, after=${periodAfter.y}`,
  );

  await screen.viewport(430, 932);
  await screen.advanceFrames(12);
  const phoneMarkets = screen.rect(await screen.byRole("tab", { name: "行情" }));
  const phoneSettings = screen.rect(await screen.byRole("tab", { name: "设置" }));
  assert.ok(phoneMarkets && phoneSettings);
  const phonePillCenter = (phoneMarkets.x + phoneSettings.x + phoneSettings.width) / 2;
  assert.ok(
    Math.abs(phonePillCenter - 215) <= 3,
    `phone tab pill should be centered horizontally: center=${phonePillCenter}`,
  );
});

test("recycled stock rows keep updating live quotes and selection after switching tabs", async () => {
  await screen.viewport(1280, 800);
  await screen.advanceFrames(12);
  await shown("综合指数", "腾讯控股", "行情");

  // Switch 行情 -> 账户 -> 行情 so StockRow cells are recycled through stockListPool.
  await click("账户");
  await shown("总资产");
  await click("行情");
  await shown("腾讯控股", "Apple");

  // Capture rendered price text snapshots across several market ticks (200ms interval -> ~13 frames @ 16ms).
  const snapshotPrices = async () =>
    (await screen.nodes())
      .map((node) => node.label)
      .filter((label) => /^\d[\d,]*\.\d{2}$/.test(label))
      .slice(0, 12)
      .join("|");

  const beforeMarkets = await snapshotPrices();
  await screen.advanceFrames(36);
  const afterMarkets = await snapshotPrices();
  assert.notEqual(
    afterMarkets,
    beforeMarkets,
    `recycled Markets rows should continue updating live prices: ${beforeMarkets}`,
  );

  // Clicking a recycled row in 行情 must switch the right-hand StockView on wide desktop.
  await click("Apple");
  await shown("AAPL");
});

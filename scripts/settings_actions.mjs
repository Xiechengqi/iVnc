// Both settings pages use the same buttons in the bar and under More.
export async function openSettingsActions(scope, action) {
    // The parent may have just resized the settings frame.
    await scope.locator(action ? `${action}:not([hidden])` : '#settings-more').evaluate(() =>
        new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    const more = scope.locator('#settings-more[aria-expanded="false"]');
    if (await more.isVisible()) await more.click();
    if (action) await scope.locator(action).click();
}

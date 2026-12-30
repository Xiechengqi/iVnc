// The desktop launcher and Settings use the same Add dialog.
export async function chooseCustomApp(scope, activate = button => button.click()) {
    await activate(scope.locator('#market-custom'));
    await scope.locator('#modal.show #app-fields').waitFor();
}

export async function openCustomApp(scope) {
    await scope.locator('#add-app-btn').click();
    await chooseCustomApp(scope);
}

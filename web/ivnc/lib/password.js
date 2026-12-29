export const passwordText = {
    zh: {
        newPassword: '新密码', confirmPassword: '确认新密码', passwordHint: '至少 4 个字符',
        passwordShort: '密码至少需要 4 个字符', passwordLong: '密码不能超过 4096 个 UTF-8 字节',
        mismatch: '两次输入的密码不一致', passwordFailed: '修改密码失败',
        default_password_forbidden: '不能使用公开的默认密码，请换一个密码。',
        password_save_failed: '无法保存新密码，原密码仍有效。请检查服务器磁盘空间和目录写入权限，或在服务器上修改 basic_auth_password 并重启 iVnc。',
    },
    en: {
        newPassword: 'New password', confirmPassword: 'Confirm new password', passwordHint: 'At least 4 characters',
        passwordShort: 'Use at least 4 characters', passwordLong: 'Password cannot exceed 4096 UTF-8 bytes',
        mismatch: 'Passwords do not match', passwordFailed: 'Could not change password',
        default_password_forbidden: 'The default password is public. Choose a different password.',
        password_save_failed: 'Could not save the new password. Your old password still works. Check disk space and directory write permissions, or change basic_auth_password on the server and restart iVnc.',
    },
};

export function passwordError(password, confirmation) {
    return password.length < 4 ? 'passwordShort' : new TextEncoder().encode(password).length > 4096 ? 'passwordLong'
        : password !== confirmation ? 'mismatch' : null;
}

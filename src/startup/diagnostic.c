// One formatter for the freestanding entry point and Rust's GStreamer checks.
#include "startup.h"
#include "sys.h"

struct output { char *data; size_t len, cap; };
struct system_info {
    char id[64], like[160], version[32], name[128], pretty[128];
    bool pipewire;
};

static void add(struct output *out, const char *s) {
    while (*s && out->len < out->cap) out->data[out->len++] = *s++;
}

static bool space(char c) { return c == ' ' || c == '\t'; }

// No shell expansion. Copy complete UTF-8 characters, dropping terminal
// controls (including C1), line separators and directional overrides.
static void value(char *dest, size_t cap, const char *p, const char *end) {
    while (p < end && space(*p)) ++p;
    char quote = p < end && (*p == '"' || *p == '\'') ? *p++ : 0;
    size_t n = 0;
    while (p < end && n < cap - 1) {
        if (quote && *p == quote) break;
        if (*p == '\\' && quote != '\'' && p + 1 < end &&
            (!quote || p[1] == '"' || p[1] == '\\' || p[1] == '$' || p[1] == '`')) ++p;
        unsigned char c = *p++;
        if (c == '\t') c = ' ';
        if (c < 32 || (c >= 127 && c < 194) || c > 244) continue;
        if (c < 127) { dest[n++] = c; continue; }
        unsigned extra = c < 224 ? 1 : c < 240 ? 2 : 3;
        if (end - p < extra || n + extra >= cap - 1) break;
        unsigned code = c & (63 >> extra);
        unsigned i = 0;
        while (i < extra && (p[i] & 192) == 128) code = (code << 6) | (p[i++] & 63);
        if (i != extra || code < 160 || (extra == 2 && code < 2048) ||
            (extra == 3 && code < 65536) || code > 0x10ffff ||
            (code >= 0xd800 && code <= 0xdfff) || (code >= 0x2028 && code <= 0x202e) ||
            (code >= 0x2066 && code <= 0x2069)) continue;
        dest[n++] = c;
        while (extra--) dest[n++] = *p++;
    }
    while (n && space(dest[n - 1])) --n;
    dest[n] = 0;
}

static void parse_os(struct system_info *os, const char *p, size_t size) {
    os->id[0] = os->like[0] = os->name[0] = os->pretty[0] = os->version[0] = 0;
    os->pipewire = false;
    const char *end = p + size;
    while (p < end) {
        const char *line = p;
        while (p < end && *p != '\n') ++p;
        while (line < p && space(*line)) ++line;
#define FIELD(key, member) \
        if (p - line >= (long)sizeof(key) && after(line, key "=")) \
            value(os->member, sizeof os->member, line + sizeof(key), p)
        FIELD("PRETTY_NAME", pretty);
        else FIELD("NAME", name);
        else FIELD("ID", id);
        else FIELD("ID_LIKE", like);
        else FIELD("VERSION_ID", version);
#undef FIELD
        if (p < end) ++p;
    }
}

static void read_os(struct system_info *os) {
    char buf[16384];
    size_t used = 0;
    int fd = open_file("/etc/os-release");
    if (fd == -ENOENT) fd = open_file("/usr/lib/os-release");
    if (fd >= 0) {
        while (used < sizeof buf) {
            long n = RETRY(sys3(read, fd, buf + used, sizeof buf - used));
            if (n < 0) { used = 0; break; }
            if (!n) break;
            used += n;
        }
        if (sys3(close, fd, 0, 0) || used == sizeof buf) used = 0;
    }
    parse_os(os, buf, used);
    // Never propose a conflicting daemon if the path exists or access was denied.
    os->pipewire = RETRY(sys3(access, "/usr/bin/pipewire-pulse", F_OK, 0)) != -ENOENT;
}

static const char *setting(char **env, const char *prefix) {
    if (env) for (; *env; ++env) {
        const char *v = after(*env, prefix);
        if (v && *v) return v;
    }
    return NULL;
}

static bool chinese(char **env) {
    const char *locale = setting(env, "LC_ALL=");
    if (!locale) locale = setting(env, "LC_MESSAGES=");
    if (!locale) locale = setting(env, "LANG=");
    return locale && after(locale, "zh");
}

static unsigned number(const char **s) {
    unsigned value = 0;
    while (digit(**s) && value < 1000000) value = value * 10 + *(*s)++ - '0';
    return value;
}

bool older(const char *v, const char *minimum) {
    if (!v || !digit(*v)) return false;
    unsigned major = number(&v), min_major = number(&minimum);
    if (major != min_major) return major < min_major;
    if (*minimum != '.') return false;
    ++minimum;
    if (*v != '.') return number(&minimum) > 0;
    ++v;
    return number(&v) < number(&minimum);
}

enum family { UNKNOWN, APT, FEDORA, EL, SUSE, TUMBLEWEED, ARCH };

static enum family identify(const char *id) {
    if (equal(id, "ubuntu") || equal(id, "debian")) return APT;
    if (equal(id, "fedora")) return FEDORA;
    if (equal(id, "rhel") || equal(id, "centos") || equal(id, "rocky") ||
        equal(id, "almalinux")) return EL;
    if (equal(id, "opensuse-tumbleweed") || after(id, "opensuse-tumbleweed-") ||
        equal(id, "opensuse-slowroll")) return TUMBLEWEED;
    if (equal(id, "opensuse-leap") ||
        equal(id, "opensuse") || equal(id, "suse")) return SUSE;
    if (equal(id, "arch")) return ARCH;
    return UNKNOWN;
}

static enum family family_for(struct system_info *os) {
    enum family family = identify(os->id);
    // ID_LIKE is ordered from closest to most distant. Its version belongs
    // to the derivative, so never compare that number to the parent's.
    char *p = os->like;
    while (*p && family == UNKNOWN) {
        while (space(*p)) ++p;
        char *token = p;
        while (*p && !space(*p)) ++p;
        char saved = *p;
        *p = 0;
        family = identify(token);
        *p = saved;
    }
    return family;
}

static bool unsupported(const struct system_info *os) {
    return (equal(os->id, "ubuntu") && older(os->version, "22.04")) ||
           (equal(os->id, "debian") && older(os->version, "12")) ||
           (equal(os->id, "rhel") && older(os->version, "9")) ||
           (equal(os->id, "opensuse-leap") && older(os->version, "15.6"));
}

// Only a numeric major may enter the command from untrusted os-release.
static void epel(struct output *out, const struct system_info *os, const char *sudo) {
    if (equal(os->id, "rhel")) {
        const char *end = os->version;
        while (digit(*end)) ++end;
        if (end == os->version || (*end && *end != '.')) return;
        add(out, "dnf install -y https://dl.fedoraproject.org/pub/epel/epel-release-latest-");
        for (const char *p = os->version; p < end && out->len < out->cap; ++p)
            out->data[out->len++] = *p;
        add(out, ".noarch.rpm && ");
    } else add(out, "dnf install -y epel-release && ");
    add(out, sudo);
}

static void install(struct output *out, struct system_info *os, const char *glibc,
                    bool root, bool audio_only) {
    enum family family = family_for(os);
    // A derivative's own VERSION_ID does not describe its SUSE base.
    bool leap = equal(os->id, "opensuse-leap") && digit(*os->version);
    bool leap15 = family == SUSE && (leap ? older(os->version, "16") : older(glibc, "2.40"));
    bool pulse = !os->pipewire && (family != SUSE || leap15);
    if (family == UNKNOWN || (audio_only && !pulse)) return;

    const char *sudo = root ? "" : "sudo ";
    if (audio_only) add(out, " ");
    add(out, sudo);
    if (family == APT) {
        if (!audio_only) {
            add(out, "apt-get update && ");
            add(out, sudo);
        }
        add(out, "apt-get install -y");
        if (!audio_only)
            add(out, " --no-install-recommends libgstreamer1.0-0 libgstreamer-plugins-base1.0-0 "
                     "libpixman-1-0 libxkbcommon0 libpulse0 libopus0 gstreamer1.0-plugins-base "
                     "gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-plugins-ugly");
    } else if (family == FEDORA || family == EL) {
        if (family == EL && !audio_only) epel(out, os, sudo);
        add(out, "dnf install -y");
        if (!audio_only)
            add(out, " gstreamer1 gstreamer1-plugins-base gstreamer1-plugins-good "
                     "gstreamer1-plugins-bad-free pixman libxkbcommon pulseaudio-libs opus");
    } else if (family == SUSE || family == TUMBLEWEED) {
        add(out, "zypper install -y");
        if (!audio_only)
            add(out, " gstreamer gstreamer-plugins-base gstreamer-plugins-good gstreamer-plugins-bad "
                     "gstreamer-plugins-ugly libpixman-1-0 libxkbcommon0 libpulse0 libopus0");
    } else if (family == ARCH) {
        add(out, "pacman -Syu --needed");
        if (!audio_only)
            add(out, " gstreamer gst-plugins-base gst-plugins-good gst-plugins-bad "
                     "gst-plugins-ugly pixman libxkbcommon libpulse opus");
    }
    if (pulse) add(out, " pulseaudio");
    // Arch ships pactl with libpulse, pulled in by pulseaudio.
    if (family != ARCH) add(out, " pulseaudio-utils");
    if (audio_only) return;
    if (family == FEDORA || family == EL) add(out, " dbus-daemon gstreamer1-plugin-openh264");
    else if (leap15) add(out, " dbus-1 gstreamer-plugin-openh264");
    else if (family == SUSE || family == TUMBLEWEED) add(out, " dbus-1-daemon");
    else add(out, " dbus");
}

static void render(struct output *out, struct system_info *os, bool zh, bool root, bool compact,
                   enum problem kind, const char *glibc, const char *required, const char *missing,
                   const char *codec) {
#define SAY(en, cn) add(out, zh ? cn : en)
    if (kind == BAD_LOADER) {
        SAY("iVnc could not load " LOADER, "iVnc 无法加载 " LOADER);
        return;
    }
    if (kind == PULSE) {
        SAY("Independent applications have no sound because the pulseaudio program is missing.",
            "缺少 pulseaudio 程序，独立应用没有声音。");
        install(out, os, glibc, root, true);
        return;
    }
    bool old = kind == GLIBC || older(glibc, DEFAULT_GLIBC);
    bool blocked = old || kind == NO_LOADER || unsupported(os);
    if (!compact) {
        if (blocked) SAY("iVnc cannot run on this system.", "iVnc 不能在当前系统上运行。");
        else if (kind == GST && !*missing) SAY("iVnc cannot start.", "iVnc 还不能启动。");
        else if (kind == GST) SAY("iVnc cannot start. GStreamer plugins are missing.",
                                  "iVnc 还不能启动：当前系统缺少 GStreamer 插件。");
        else SAY("iVnc cannot start. Runtime libraries are missing.", "iVnc 还不能启动：当前系统缺少运行库。");
        SAY("\n\nCurrent system: ", "\n\n当前系统：");
        if (*os->pretty) add(out, os->pretty);
        else {
            add(out, *os->name ? os->name : *os->id ? os->id : "Linux");
            if (*os->version) { add(out, " "); add(out, os->version); }
        }
        SAY(" (x86_64", "（x86_64");
        if (glibc) {
            SAY(", glibc ", "，glibc ");
            add(out, glibc);
        } else if (kind == NO_LOADER && sys3(access, MUSL, 0, 0) == 0) SAY(", musl", "，musl");
        SAY(")\n", "）\n");
    } else add(out, "iVnc ");
    if (blocked) {
        SAY("Reason: ", "原因：");
        if (kind == NO_LOADER) SAY("Missing glibc loader " LOADER ". ", "缺少 glibc 加载器 " LOADER "。");
        if (old || kind == NO_LOADER) {
            SAY("Requires glibc ", "需要 glibc ");
            add(out, required && older(DEFAULT_GLIBC, required) ? required : DEFAULT_GLIBC);
            SAY(" or later.", " 或更高版本。");
        } else SAY("This distribution release is too old.", "发行版版本过低。");
    } else {
        if (codec && *codec) {
            SAY("No usable GStreamer ", "没有可用的 GStreamer ");
            add(out, codec);
            SAY(" encoder.", " 编码器。");
            if (*missing) add(out, compact ? " " : "\n");
        }
        if (*missing) {
            SAY("Missing: ", "缺少：");
            for (const char *s = missing; *s; ++s) {
                if (*s == ' ') SAY(", ", "、");
                else if (out->len < out->cap) out->data[out->len++] = *s;
            }
        }
        if (family_for(os) != UNKNOWN) {
            if (compact) SAY(" ; ", "；");
            else SAY("\n\nInstall with:\n  ", "\n\n安装命令：\n  ");
            install(out, os, glibc, root, false);
            if (!compact) SAY("\n\nRun ivnc again after installation.", "\n\n装好后重新运行 ivnc 即可。");
            return;
        }
        add(out, compact ? " " : "\n");
        SAY("Required components: ", "需要的组件：");
        add(out, "GStreamer (base, good, bad, ugly, H.264), pixman, libxkbcommon, "
                 "libpulse, Opus, PulseAudio, D-Bus.");
    }
    if (!compact) {
        SAY("\n\nSupported systems (x86_64):\n  ", "\n\n支持的系统（x86_64）：\n  ");
        SAY("Ubuntu 22.04+, Debian 12+, Fedora, RHEL / Rocky / AlmaLinux 9+, Arch Linux, openSUSE Leap 15.6+ / Tumbleweed",
            "Ubuntu 22.04+、Debian 12+、Fedora、RHEL / Rocky / AlmaLinux 9+、Arch Linux、openSUSE Leap 15.6+ / Tumbleweed");
        SAY("\n\nYou can also run iVnc with Docker from the directory containing ivnc.toml:\n  ", "\n\n也可以在 ivnc.toml 所在目录用 Docker 运行：\n  ");
        add(out, "docker run -d --name ivnc -p 8008:8008 "
                 "--mount \"type=bind,source=$PWD/ivnc.toml,target=/etc/ivnc.toml,readonly\" "
                 "-v ivnc-data:/root/.ivnc "
                 "-v miao-data:/root/.miao ghcr.io/xiechengqi/ivnc:latest\n  ");
    } else add(out, " ");
    add(out, "https://github.com/Xiechengqi/iVnc/blob/main/docs/DEPLOYMENT.md");
#undef SAY
}

void report(const struct issue *issue, const char *glibc, char **env, bool compact) {
    struct system_info os;
    read_os(&os);
    const char *upgrade = setting(env, "IVNC_UPGRADE_CHECK=");
    if (upgrade && equal(upgrade, "1")) compact = true;
    char text[16384];
    struct output out = {text, 0, sizeof text};
    render(&out, &os, chinese(env), sys3(geteuid, 0, 0, 0) == 0, compact,
           issue->kind, glibc, issue->required, issue->missing, NULL);
    add(&out, "\n");
    for (size_t i = 0; i < out.len;) {
        long n = RETRY(sys3(write, 2, text + i, out.len - i));
        if (n <= 0) break;
        i += n;
    }
    finish(issue->kind == BAD_LOADER ? 127 : 1);
}

// Only called after relocation. A null element list denotes the optional
// PulseAudio warning. Rust owns all arguments and the result buffer.
size_t ivnc_runtime_message(char *text, size_t cap, char **env, const char *glibc,
                            const char *elements, const char *codec, int compact) {
    struct system_info os;
    read_os(&os);
    struct output out = {text, 0, cap};
    render(&out, &os, chinese(env), sys3(geteuid, 0, 0, 0) == 0, compact,
           elements ? GST : PULSE, glibc, NULL, elements, codec);
    return out.len;
}

// Run via scripts/startup_check_test.py. Exercise the freestanding formatter
// against explicit inputs without replacing the host's /etc/os-release.
#include <assert.h>
#include <stdio.h>
#include <string.h>
#include "../src/startup/diagnostic.c"

static struct system_info os;
static char text[16384];

static void system_is(const char *release) {
    parse_os(&os, release, strlen(release));
}

static void message(enum problem kind, const char *version, bool zh, bool compact) {
    struct output out = {text, 0, sizeof text - 1};
    render(&out, &os, zh, false, compact, kind, version, "2.34",
           kind == GST ? "videoscale rtph264pay" : "liba.so.1 libb.so.2", kind == GST ? "H.264" : NULL);
    text[out.len] = 0;
}

static void test_os(void) {
    system_is("");
    assert(!*os.pretty && family_for(&os) == UNKNOWN);
    system_is("#ID=ubuntu\nID=unknown\nID_LIKE='upstream ubuntu debian'\n"
              "PRETTY_NAME=\"Mint \\\"X\\\" \\$Y \\\\ Test\"\nVERSION_ID=3.1");
    assert(!strcmp(os.pretty, "Mint \"X\" $Y \\ Test"));
    assert(!unsupported(&os) && family_for(&os) == APT);
    system_is("ID=pop\nID_LIKE=ubuntu\nNAME=Pop!\\ OS\nVERSION_ID=1");
    assert(!strcmp(os.name, "Pop! OS") && family_for(&os) == APT && !unsupported(&os));
    system_is("ID_LIKE=notdebian\nPRETTY_NAME='中\033[31m\r\t\177\302\205\342\200\256文'\nID=fake");
    assert(!strcmp(os.pretty, "中[31m 文") && family_for(&os) == UNKNOWN);
    char hostile[1024] = "PRETTY_NAME=";
    memset(hostile + 12, 'a', sizeof hostile - 12);
    parse_os(&os, hostile, sizeof hostile);
    assert(strlen(os.pretty) == sizeof os.pretty - 1);
    system_is("ID=manjaro\nID_LIKE=arch");
    assert(family_for(&os) == ARCH);
    system_is("ID=centos\nID_LIKE=\"rhel fedora\"");
    assert(family_for(&os) == EL);
    system_is("ID=almalinux\nID_LIKE=rhel\nVERSION_ID=8");
    assert(family_for(&os) == EL && !unsupported(&os));
    system_is("ID=opensuse-leap\nVERSION_ID=15.5");
    assert(unsupported(&os));
    system_is("ID=opensuse-leap\nVERSION_ID=15.6");
    assert(family_for(&os) == SUSE && !unsupported(&os));
    system_is("ID=debian\nVERSION_ID=11");
    assert(unsupported(&os));
    system_is("ID=ubuntu\nVERSION_ID=22.04");
    assert(!unsupported(&os));
    system_is("ID=rhel\nVERSION_ID=8.10");
    assert(unsupported(&os));
    assert(older("2.9", "2.34") && !older("2.34", "2.34") && !older("3.2", "2.34"));
}

static void test_list(void) {
    struct issue issue;
    char ok[] = "\tliba.so => /lib/liba.so (0x123)\nignored: not found\n";
    assert(!parse_list(ok, &issue));
    char missing[] = "\tliba.so.1 => not found\n\tlibc.so.6 => /lib64/libc.so.6 (0x123)\n"
                     "  libb.so.2 => not found";
    assert(parse_list(missing, &issue) && issue.kind == LIBRARIES);
    assert(!strcmp(issue.missing, "liba.so.1 libb.so.2"));
    char old[] = "./ivnc: /lib/libc.so.6: version `GLIBC_2.34' not found (required by ./ivnc)\n"
                 "\tliba.so.1 => not found\n./ivnc: version `GLIBC_2.31' not found\n";
    assert(parse_list(old, &issue) && issue.kind == GLIBC && !strcmp(issue.required, "2.34"));
    char newer[] = "/test: version 'GLIBC_2.38' not found (required by /test)\n";
    assert(parse_list(newer, &issue) && !strcmp(issue.required, "2.38"));
}

static void test_messages(void) {
    assert(chinese((char *[]){"LANG=C", "LC_ALL=zh_HK", NULL}));
    assert(chinese((char *[]){"LC_ALL=", "LANG=C", "LC_MESSAGES=zh_CN.UTF-8", NULL}));
    assert(chinese((char *[]){"LANG=zh", NULL}));
    assert(!chinese((char *[]){"LANG=zh", "LC_MESSAGES=C", NULL}));
    assert(!chinese(NULL));
    system_is("PRETTY_NAME='Ubuntu Test'\nID=ubuntu\nVERSION_ID=24.04");
    message(LIBRARIES, "2.39", true, false);
    assert(strstr(text, "当前系统：Ubuntu Test（x86_64，glibc 2.39）"));
    assert(strstr(text, "缺少：liba.so.1、libb.so.2"));
    assert(strstr(text, "sudo apt-get update && sudo apt-get install -y"));
    assert(strstr(text, "pulseaudio-utils dbus\n\n装好后"));
    message(GLIBC, "2.31", false, false);
    assert(strstr(text, "glibc 2.34 or later") && strstr(text, "docker run") && !strstr(text, "apt-get"));
    message(NO_LOADER, NULL, true, false);
    assert(strstr(text, LOADER) && strstr(text, "支持的系统") && strstr(text, "Docker"));
    message(BAD_LOADER, NULL, false, false);
    assert(strstr(text, LOADER) && !strstr(text, "Supported"));
    message(GST, "2.35", false, true);
    assert(!strchr(text, '\n') && strstr(text, "H.264 encoder") && strstr(text, "rtph264pay"));
    assert(strstr(text, "apt-get") && strstr(text, "pulseaudio-utils dbus"));
    message(PULSE, "2.35", true, false);
    assert(!strcmp(text, "缺少 pulseaudio 程序，独立应用没有声音。 sudo apt-get install -y pulseaudio pulseaudio-utils"));
    system_is("ID=unknown\nNAME=Test\nVERSION_ID=42");
    message(LIBRARIES, "2.39", false, false);
    assert(strstr(text, "Test 42") && strstr(text, "libb.so.2") && strstr(text, "GStreamer"));
    assert(strstr(text, "Supported systems") && strstr(text, "docker run") && !strstr(text, "sudo"));
    message(PULSE, "2.39", false, false);
    assert(!strcmp(text, "Independent applications have no sound because the pulseaudio program is missing."));
}

static void command(const char *glibc, bool root) {
    struct output out = {text, 0, sizeof text - 1};
    install(&out, &os, glibc, root, false);
    text[out.len] = 0;
}

static void test_packages(void) {
    static const struct package_case {
        const char *release, *glibc, *manager, *dbus;
        bool pulse;
    } cases[] = {
        {"ID=debian", "2.36", "apt-get install -y", "dbus", true},
        {"ID=ubuntu", "2.39", "apt-get install -y", "dbus", true},
        {"ID=fedora", "2.40", "dnf install -y", "dbus-daemon", true},
        {"ID=rhel\nVERSION_ID=9.5", "2.34", "dnf install -y", "dbus-daemon", true},
        {"ID=rocky", "2.34", "dnf install -y", "dbus-daemon", true},
        {"ID=arch", "2.41", "pacman -Syu --needed", "dbus", true},
        // Explicit versions/rolling IDs take precedence over the glibc heuristic.
        {"ID=opensuse-leap\nVERSION_ID=15.6", "2.41", "zypper install -y", "dbus-1", true},
        {"ID=opensuse-leap\nVERSION_ID=16.0", "2.39", "zypper install -y", "dbus-1-daemon", false},
        {"ID=opensuse-tumbleweed", "2.41", "zypper install -y", "dbus-1-daemon", true},
        {"ID=opensuse-tumbleweed-custom", "2.39", "zypper install -y", "dbus-1-daemon", true},
        {"ID=rolling\nID_LIKE='other opensuse-tumbleweed suse'", "2.39", "zypper install -y", "dbus-1-daemon", true},
        {"ID=other\nID_LIKE=suse\nVERSION_ID=99", "2.39", "zypper install -y", "dbus-1", true},
        {"ID=other\nID_LIKE=suse\nVERSION_ID=15.6", "2.40", "zypper install -y", "dbus-1-daemon", false},
    };
    const char *warning = "Independent applications have no sound because the pulseaudio program is missing.";
    for (size_t i = 0; i < sizeof cases / sizeof cases[0]; ++i) {
        const struct package_case *c = &cases[i];
        system_is(c->release);
        for (int pipewire = 0; pipewire <= 1; ++pipewire) {
            os.pipewire = pipewire;
            bool pulse = c->pulse && !pipewire;
            bool arch = family_for(&os) == ARCH;
            command(c->glibc, true);
            assert(!strstr(text, "sudo") && !strchr(text, '\n') && strstr(text, c->manager));
            assert(strstr(text, "opus") && strstr(text, "pixman") && strstr(text, "gstreamer"));
            assert(strstr(text, "xkbcommon") && strstr(text, c->dbus));
            assert((strstr(text, " pulseaudio ") != NULL) == pulse);
            assert((strstr(text, " pulseaudio-utils ") != NULL) == !arch);
            if (!strncmp(c->manager, "zypper", 6)) {
                assert(strstr(text, "gstreamer-plugins-bad gstreamer-plugins-ugly"));
                if (equal(c->dbus, "dbus-1"))
                    assert(strstr(text, " dbus-1 gstreamer-plugin-openh264"));
                else
                    assert(!strstr(text, "openh264") && !strstr(text, " dbus-1 "));
            }
            if (!strncmp(c->manager, "dnf", 3))
                assert(strstr(text, "pulseaudio-libs") && strstr(text, "gstreamer1-plugin-openh264"));
            message(PULSE, c->glibc, false, false);
            char expected[256];
            if (pulse)
                snprintf(expected, sizeof expected, "%s sudo %s pulseaudio%s", warning,
                         c->manager, arch ? "" : " pulseaudio-utils");
            else
                snprintf(expected, sizeof expected, "%s", warning);
            assert(!strcmp(text, expected));
        }
    }
}

static void test_epel(void) {
    system_is("ID=rhel\nVERSION_ID=\"9.5\"");
    command("2.34", false);
    assert(strstr(text, "sudo dnf install -y https://dl.fedoraproject.org/pub/epel/"
                        "epel-release-latest-9.noarch.rpm && sudo dnf install -y gstreamer1"));
    system_is("ID=rhel\nVERSION_ID=10");
    command("2.39", true);
    assert(strstr(text, "epel-release-latest-10.noarch.rpm && dnf install -y gstreamer1"));
    system_is("ID=rhel\nVERSION_ID='9.5$(whoami)'");
    command("2.34", true);
    assert(strstr(text, "epel-release-latest-9.noarch.rpm") && !strstr(text, "whoami"));
    const char *invalid[] = {"ID=rhel", "ID=rhel\nVERSION_ID=.1", "ID=rhel\nVERSION_ID=latest",
                             "ID=rhel\nVERSION_ID='9$(whoami).1'"};
    for (size_t i = 0; i < sizeof invalid / sizeof invalid[0]; ++i) {
        system_is(invalid[i]);
        command("2.39", false);
        assert(!strstr(text, "epel") && !strstr(text, "whoami") && strstr(text, "sudo dnf install -y gstreamer1"));
    }
    const char *others[] = {"ID=rocky", "ID=almalinux", "ID=centos", "ID=other\nID_LIKE='rhel fedora'"};
    for (size_t i = 0; i < sizeof others / sizeof others[0]; ++i) {
        system_is(others[i]);
        command("2.34", false);
        assert(strstr(text, "sudo dnf install -y epel-release && sudo dnf install -y gstreamer1"));
    }
}

int main(void) {
    test_os();
    test_list();
    test_messages();
    test_packages();
    test_epel();
    puts("startup parser and diagnostics OK");
    return 0;
}

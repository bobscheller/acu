#include "theme.h"

#include <QColor>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonDocument>
#include <QLocalSocket>
#include <QRegularExpression>
#include <cmath>

namespace {
QString validHexOr(const QJsonObject &obj, const QString &key, const QString &fallback) {
    const QString v = obj.value(key).toString().trimmed();
    static const QRegularExpression re(QStringLiteral("^#[0-9a-fA-F]{6}$"));
    return re.match(v).hasMatch() ? v.toUpper() : fallback;
}
} // namespace

Theme::Theme(const QString &currentDirectory, QObject *parent, bool enableHyprIpc)
    : QObject(parent),
      m_directory(currentDirectory.isEmpty()
                      ? QDir::homePath() + QStringLiteral("/.local/state/omarchy/current")
                      : currentDirectory),
      m_enableHyprIpc(enableHyprIpc) {
    m_debounce.setSingleShot(true);
    m_debounce.setInterval(80);
    connect(&m_watcher, &QFileSystemWatcher::directoryChanged, this, [this] { m_debounce.start(); });
    connect(&m_watcher, &QFileSystemWatcher::fileChanged, this, [this] { m_debounce.start(); });
    connect(&m_debounce, &QTimer::timeout, this, &Theme::reload);

    if (m_enableHyprIpc && !qEnvironmentVariableIsEmpty("HYPRLAND_INSTANCE_SIGNATURE")) {
        m_roundingPoll.setInterval(1500);
        connect(&m_roundingPoll, &QTimer::timeout, this, &Theme::refreshRounding);
        m_roundingPoll.start();
    }
    reload();
}

QString Theme::readColorValue(const QString &tomlText, const QString &key, const QString &fallback) {
    const QString pattern = QString(R"re(^\s*%1\s*=\s*["'](#[0-9a-fA-F]{6})["'])re")
                                .arg(QRegularExpression::escape(key));
    const QRegularExpression re(pattern, QRegularExpression::MultilineOption);
    const auto match = re.match(tomlText);
    return match.hasMatch() ? match.captured(1) : fallback;
}

QString Theme::accentForeground() const {
    if (!m_accentForegroundOverride.isEmpty())
        return m_accentForegroundOverride;
    const QColor c(m_accent);
    auto linear = [](double v) {
        return v <= 0.04045 ? v / 12.92 : std::pow((v + 0.055) / 1.055, 2.4);
    };
    const double lum =
        0.2126 * linear(c.redF()) + 0.7152 * linear(c.greenF()) + 0.0722 * linear(c.blueF());
    return lum > 0.179 ? QStringLiteral("#000000") : QStringLiteral("#ffffff");
}

void Theme::refreshRounding() {
    if (!m_enableHyprIpc)
        return;
    const QString sig = qEnvironmentVariable("HYPRLAND_INSTANCE_SIGNATURE");
    if (sig.isEmpty())
        return;
    QString runtimeDir = qEnvironmentVariable("XDG_RUNTIME_DIR");
    if (runtimeDir.isEmpty())
        runtimeDir = QStringLiteral("/tmp");
    const QString sockPath = runtimeDir + QStringLiteral("/hypr/") + sig + QStringLiteral("/.socket.sock");

    QLocalSocket sock;
    sock.connectToServer(sockPath);
    if (!sock.waitForConnected(100))
        return;
    sock.write("j/getoption decoration:rounding");
    sock.flush();
    if (!sock.waitForReadyRead(100))
        return;
    const QByteArray payload = sock.readAll();
    const auto obj = QJsonDocument::fromJson(payload).object();
    const auto val = obj.value(QStringLiteral("int"));
    if (val.isDouble()) {
        const int r = qMax(0, val.toInt(0));
        if (r != m_radius) {
            m_radius = r;
            if (!m_useSettingsTheme || m_presetId == QLatin1String("system_auto")) {
                emit changed();
            }
        }
    }
}

void Theme::applyEffectiveSystemColors() {
    m_background = validHexOr(m_overrides, QStringLiteral("background"), m_sysBackground);
    m_surface = validHexOr(m_overrides, QStringLiteral("surface"), m_sysSurface);
    m_surfaceAlt = validHexOr(m_overrides, QStringLiteral("surface_alt"), m_sysSurfaceAlt);
    m_surfaceHover = validHexOr(
        m_overrides,
        QStringLiteral("surface_hover"),
        QColor(m_sysSurfaceAlt).lighter(118).name(QColor::HexRgb).toUpper()
    );
    m_inputBackground = validHexOr(
        m_overrides,
        QStringLiteral("input_background"),
        QColor(m_sysSurface).darker(118).name(QColor::HexRgb).toUpper()
    );
    m_border = validHexOr(m_overrides, QStringLiteral("border"), m_sysMuted);
    m_borderHover = validHexOr(
        m_overrides,
        QStringLiteral("border_hover"),
        QColor(m_sysMuted).lighter(125).name(QColor::HexRgb).toUpper()
    );
    m_foreground = validHexOr(m_overrides, QStringLiteral("foreground"), m_sysForeground);
    m_muted = validHexOr(m_overrides, QStringLiteral("muted"), m_sysMuted);
    m_accent = validHexOr(m_overrides, QStringLiteral("accent"), m_sysAccent);
    m_accentForegroundOverride = validHexOr(m_overrides, QStringLiteral("accent_foreground"), QString());
    m_success = validHexOr(m_overrides, QStringLiteral("success"), m_sysSuccess);
    m_warning = validHexOr(m_overrides, QStringLiteral("warning"), m_sysWarning);
    m_danger = validHexOr(m_overrides, QStringLiteral("danger"), m_sysDanger);
    m_cursor = validHexOr(m_overrides, QStringLiteral("cursor"), m_accent);
}

void Theme::applySettingsTheme(const QJsonObject &themeObj) {
    m_useSettingsTheme = true;
    const QString preset = themeObj.value(QStringLiteral("preset")).toString(QStringLiteral("antigravity_dark"));
    m_presetId = preset;
    m_overrides = themeObj.value(QStringLiteral("overrides")).toObject();
    const QJsonObject colors = themeObj.value(QStringLiteral("colors")).toObject();

    if (themeObj.contains(QStringLiteral("corner_radius")))
        m_cornerRadius = qBound(0, themeObj.value(QStringLiteral("corner_radius")).toInt(16), 24);
    if (themeObj.contains(QStringLiteral("hud_opacity")))
        m_hudOpacity = qBound(0.5, themeObj.value(QStringLiteral("hud_opacity")).toDouble(0.96), 1.0);

    if (preset == QLatin1String("system_auto")) {
        applyEffectiveSystemColors();
    } else {
        m_background = validHexOr(colors, QStringLiteral("background"), m_background);
        m_surface = validHexOr(colors, QStringLiteral("surface"), m_surface);
        m_surfaceAlt = validHexOr(colors, QStringLiteral("surface_alt"), m_surfaceAlt);
        m_surfaceHover = validHexOr(colors, QStringLiteral("surface_hover"), m_surfaceHover);
        m_inputBackground = validHexOr(colors, QStringLiteral("input_background"), m_inputBackground);
        m_border = validHexOr(colors, QStringLiteral("border"), m_border);
        m_borderHover = validHexOr(colors, QStringLiteral("border_hover"), m_borderHover);
        m_foreground = validHexOr(colors, QStringLiteral("foreground"), m_foreground);
        m_muted = validHexOr(colors, QStringLiteral("muted"), m_muted);
        m_accent = validHexOr(colors, QStringLiteral("accent"), m_accent);
        m_accentForegroundOverride = validHexOr(colors, QStringLiteral("accent_foreground"), QString());
        m_success = validHexOr(colors, QStringLiteral("success"), m_success);
        m_warning = validHexOr(colors, QStringLiteral("warning"), m_warning);
        m_danger = validHexOr(colors, QStringLiteral("danger"), m_danger);
        m_cursor = validHexOr(colors, QStringLiteral("cursor"), m_accent);
    }

    emit changed();
}

void Theme::reload() {
    refreshRounding();

    const QStringList existing = m_watcher.files() + m_watcher.directories();
    if (!existing.isEmpty())
        m_watcher.removePaths(existing);

    QString ancestor = m_directory;
    while (!QFileInfo::exists(ancestor) && ancestor != QStringLiteral("/"))
        ancestor = QFileInfo(ancestor).absolutePath();

    QStringList watchPaths{
        ancestor,
        QFileInfo(ancestor).absolutePath(),
        m_directory,
        m_directory + QStringLiteral("/theme"),
        m_directory + QStringLiteral("/theme/colors.toml"),
    };
    watchPaths.removeDuplicates();
    for (const auto &p : watchPaths) {
        if (QFileInfo::exists(p))
            m_watcher.addPath(p);
    }

    QFile file(m_directory + QStringLiteral("/theme/colors.toml"));
    QString toml;
    if (file.open(QIODevice::ReadOnly))
        toml = QString::fromUtf8(file.readAll());

    const QString newAccent = readColorValue(toml, QStringLiteral("accent"), QStringLiteral("#FFD60A"));
    const QString newBg = readColorValue(toml, QStringLiteral("background"), QStringLiteral("#282828"));
    const QString newDarkBg = readColorValue(toml, QStringLiteral("dark_background"), QStringLiteral("#1e1e1e"));
    const QString newLightBg = readColorValue(toml, QStringLiteral("lighter_background"), QStringLiteral("#3c3836"));
    const QString newFg = readColorValue(toml, QStringLiteral("foreground"), QStringLiteral("#d4be98"));
    const QString newMuted = readColorValue(toml, QStringLiteral("muted"), QStringLiteral("#665c54"));
    const QString newDanger = readColorValue(toml, QStringLiteral("red"), QStringLiteral("#ea6962"));
    const QString newWarn = readColorValue(toml, QStringLiteral("yellow"), QStringLiteral("#d8a657"));
    const QString newSuccess = readColorValue(toml, QStringLiteral("green"), QStringLiteral("#a9b665"));

    const bool sysChanged =
        (newAccent != m_sysAccent || newBg != m_sysBackground || newDarkBg != m_sysSurface ||
         newLightBg != m_sysSurfaceAlt || newFg != m_sysForeground || newMuted != m_sysMuted ||
         newDanger != m_sysDanger || newWarn != m_sysWarning || newSuccess != m_sysSuccess);

    if (sysChanged) {
        m_sysAccent = newAccent;
        m_sysBackground = newBg;
        m_sysSurface = newDarkBg;
        m_sysSurfaceAlt = newLightBg;
        m_sysForeground = newFg;
        m_sysMuted = newMuted;
        m_sysDanger = newDanger;
        m_sysWarning = newWarn;
        m_sysSuccess = newSuccess;
    }

    if (!m_useSettingsTheme || m_presetId == QLatin1String("system_auto")) {
        if (sysChanged) {
            applyEffectiveSystemColors();
            emit changed();
        }
    }
}

#include "ipc_client.h"

#include <QCoreApplication>
#include <QJsonDocument>
#ifndef Q_OS_WIN
#include <unistd.h>
#endif

IpcClient::IpcClient(const QString &socketPath, QObject *parent)
    : QObject(parent),
      m_socketPath(socketPath.isEmpty() ? defaultSocketPath() : socketPath) {
    m_reconnectTimer.setInterval(600);
    connect(&m_reconnectTimer, &QTimer::timeout, this, &IpcClient::tryConnect);

    connect(&m_socket, &QLocalSocket::connected, this, [this] {
        m_readBuffer.clear();
        setConnected(true);
        sendRequest(
            QStringLiteral("core.registerHud"),
            {{QStringLiteral("pid"), static_cast<qint64>(QCoreApplication::applicationPid())}}
        );
    });
    connect(&m_socket, &QLocalSocket::disconnected, this, [this] {
        setConnected(false);
        if (m_started && !m_reconnectTimer.isActive())
            m_reconnectTimer.start();
    });
    connect(&m_socket, &QLocalSocket::errorOccurred, this, [this](QLocalSocket::LocalSocketError) {
        if (m_socket.state() != QLocalSocket::ConnectedState)
            setConnected(false);
    });
    connect(&m_socket, &QLocalSocket::readyRead, this, &IpcClient::onReadyRead);
}

QString IpcClient::defaultSocketPath() {
    const QString overridePath = qEnvironmentVariable("ACU_SOCKET_PATH");
    if (!overridePath.isEmpty())
        return overridePath;
#ifdef Q_OS_WIN
    return QStringLiteral("acu-daemon-") + qEnvironmentVariable("USERNAME", QStringLiteral("user"));
#elif defined(Q_OS_MACOS)
    const QString tmp = qEnvironmentVariable("TMPDIR", QStringLiteral("/tmp"));
    return tmp + QStringLiteral("/acu-%1/daemon.sock").arg(static_cast<qulonglong>(getuid()));
#else
    const QString runtime = qEnvironmentVariable("XDG_RUNTIME_DIR");
    if (!runtime.isEmpty())
        return runtime + QStringLiteral("/acu/daemon.sock");
    return QStringLiteral("/tmp/acu-%1/daemon.sock").arg(static_cast<qulonglong>(getuid()));
#endif
}

void IpcClient::start() {
    m_started = true;
    tryConnect();
    m_reconnectTimer.start();
}

void IpcClient::stop() {
    m_started = false;
    m_reconnectTimer.stop();
    if (m_socket.state() != QLocalSocket::UnconnectedState)
        m_socket.disconnectFromServer();
    setConnected(false);
}

void IpcClient::tryConnect() {
    if (!m_started)
        return;
    if (m_socket.state() == QLocalSocket::ConnectedState ||
        m_socket.state() == QLocalSocket::ConnectingState)
        return;
    m_socket.connectToServer(m_socketPath);
}

void IpcClient::setConnected(bool value) {
    if (m_connected != value) {
        m_connected = value;
        emit connectedChanged(m_connected);
    }
}

int IpcClient::sendRequest(const QString &method, const QJsonObject &params) {
    if (m_socket.state() != QLocalSocket::ConnectedState)
        return -1;
    const int id = m_nextId++;
    QJsonObject msg{
        {QStringLiteral("jsonrpc"), QStringLiteral("2.0")},
        {QStringLiteral("id"), id},
        {QStringLiteral("method"), method},
        {QStringLiteral("params"), params},
    };
    m_socket.write(QJsonDocument(msg).toJson(QJsonDocument::Compact) + '\n');
    m_socket.flush();
    return id;
}

void IpcClient::sendResponse(const QJsonValue &id, const QJsonObject &result) {
    if (m_socket.state() != QLocalSocket::ConnectedState)
        return;
    QJsonObject msg{
        {QStringLiteral("jsonrpc"), QStringLiteral("2.0")},
        {QStringLiteral("id"), id},
        {QStringLiteral("result"), result},
    };
    m_socket.write(QJsonDocument(msg).toJson(QJsonDocument::Compact) + '\n');
    m_socket.flush();
}

void IpcClient::onReadyRead() {
    static constexpr int kMaxIpcBufferBytes = 8 * 1024 * 1024;
    m_readBuffer.append(m_socket.readAll());
    if (m_readBuffer.size() > kMaxIpcBufferBytes) {
        m_readBuffer.clear();
        m_socket.disconnectFromServer();
        return;
    }
    while (true) {
        const int nl = m_readBuffer.indexOf('\n');
        if (nl < 0)
            break;
        const QByteArray line = m_readBuffer.left(nl).trimmed();
        m_readBuffer.remove(0, nl + 1);
        if (!line.isEmpty())
            handleLine(line);
    }
}

void IpcClient::handleLine(const QByteArray &line) {
    const auto doc = QJsonDocument::fromJson(line);
    if (!doc.isObject())
        return;
    const QJsonObject obj = doc.object();
    const bool hasMethod = obj.contains(QStringLiteral("method"));
    const bool hasId = obj.contains(QStringLiteral("id")) && !obj.value(QStringLiteral("id")).isNull();

    if (hasMethod && hasId) {
        emit requestReceived(
            obj.value(QStringLiteral("id")),
            obj.value(QStringLiteral("method")).toString(),
            obj.value(QStringLiteral("params")).toObject()
        );
    } else if (hasMethod) {
        emit notificationReceived(
            obj.value(QStringLiteral("method")).toString(),
            obj.value(QStringLiteral("params")).toObject()
        );
    } else if (hasId) {
        emit responseReceived(
            obj.value(QStringLiteral("id")).toInt(-1),
            obj.value(QStringLiteral("result")),
            obj.value(QStringLiteral("error")).toObject()
        );
    }
}

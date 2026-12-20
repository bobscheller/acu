#pragma once

#include <QByteArray>
#include <QJsonObject>
#include <QJsonValue>
#include <QLocalSocket>
#include <QObject>
#include <QTimer>

class IpcClient : public QObject {
    Q_OBJECT
    Q_PROPERTY(bool connected READ isConnected NOTIFY connectedChanged)

public:
    explicit IpcClient(const QString &socketPath = {}, QObject *parent = nullptr);

    static QString defaultSocketPath();
    bool isConnected() const { return m_connected; }
    QString socketPath() const { return m_socketPath; }

    void start();
    void stop();

    int sendRequest(const QString &method, const QJsonObject &params = {});
    void sendResponse(const QJsonValue &id, const QJsonObject &result);

signals:
    void connectedChanged(bool connected);
    void notificationReceived(const QString &method, const QJsonObject &params);
    void requestReceived(const QJsonValue &id, const QString &method, const QJsonObject &params);
    void responseReceived(int id, const QJsonValue &result, const QJsonObject &error);

private:
    void tryConnect();
    void onReadyRead();
    void handleLine(const QByteArray &line);
    void setConnected(bool value);

    QString m_socketPath;
    QLocalSocket m_socket;
    QTimer m_reconnectTimer;
    QByteArray m_readBuffer;
    bool m_connected = false;
    bool m_started = false;
    int m_nextId = 1;
};

part of '../rpi_node_network.dart';

/// Includes a small allowance for aborting the final socket.
Duration? get pairedConnectionTimeout {
  final core = NodeNetwork.current;
  return core == null
      ? null
      : core.directTimeout + core.roamTimeout + const Duration(seconds: 1);
}

class ForwardRoute {
  const ForwardRoute(this.name, this.open, {this.discard, this.identity});
  final String name;
  // Never use a display label as the identity of a replaced endpoint.
  final Object? identity;
  Object get _key => identity ?? name;
  final Future<int?> Function() open;
  final void Function()? discard;
}

/// Dials a paired node over LAN or an optional local TCP forward. The HTTP
/// authority, TLS identity and cookie origin are the same on either route.
HttpClient pinnedNodeClient(
  Uri origin,
  String pin, {
  Future<int?> Function()? relayPort,
  List<ForwardRoute> Function()? routes,
  void Function(String route)? onConnected,
  Duration? directTimeout,
  Duration? relayTimeout,
}) {
  // Share route selection across concurrent HTTP and WebSocket handshakes.
  Future<void> selecting = Future.value();
  Object? lastSuccess;
  final context = SecurityContext(withTrustedRoots: false);
  bool matchesPin(X509Certificate certificate) =>
      sha256.convert(certificate.der).toString() == pin;

  return HttpClient(context: context)
    ..connectionFactory = (uri, proxyHost, proxyPort) async {
      if (uri.origin != origin.origin ||
          proxyHost != null ||
          proxyPort != null) {
        throw const HandshakeException('Unexpected pairing endpoint.');
      }

      var cancelled = false;
      void Function()? cancelAttempt;
      void checkCancelled() {
        if (cancelled) throw const SocketException('Connection cancelled.');
      }

      Future<SecureSocket> dial(
        Object host,
        int port,
        Duration? timeout,
        String route,
      ) async {
        checkCancelled();
        Socket? socket;
        var expired = false;
        Future<SecureSocket> handshake() async {
          final task = await Socket.startConnect(host, port);
          if (cancelled || expired) {
            task.cancel();
            // Observe the cancelled socket future so it cannot report an
            // unhandled error after the connection deadline.
            try {
              (await task.socket).destroy();
            } on IOException {
              // The connect has already been cancelled.
            }
            throw const SocketException('Connection cancelled.');
          }
          cancelAttempt = task.cancel;
          final raw = socket = await task.socket;
          if (expired || cancelled) {
            raw.destroy();
            throw const SocketException('Connection cancelled.');
          }
          cancelAttempt = raw.destroy;
          var sawCertificate = false;
          final SecureSocket tls;
          try {
            tls = await SecureSocket.secure(
              raw,
              host: uri.host,
              context: context,
              onBadCertificate: (certificate) {
                sawCertificate = true;
                return matchesPin(certificate);
              },
            );
          } on HandshakeException {
            // A loopback listener can accept TCP before the mesh has a route
            // and then close without forwarding a TLS handshake.
            if (route == 'direct' || sawCertificate) rethrow;
            throw const SocketException('Forward not ready.');
          }
          if (expired || cancelled) {
            tls.destroy();
            throw const SocketException('Connection cancelled.');
          }
          cancelAttempt = tls.destroy;
          final leaf = tls.peerCertificate;
          if (leaf == null || !matchesPin(leaf)) {
            tls.destroy();
            throw const HandshakeException('Unexpected pairing certificate.');
          }
          return tls;
        }

        try {
          final pending = handshake();
          final tls = timeout == null
              ? await pending
              : await pending.timeout(
                  timeout,
                  onTimeout: () {
                    expired = true;
                    cancelAttempt?.call();
                    throw TimeoutException(
                      'Node connection timed out.',
                      timeout,
                    );
                  },
                );
          onConnected?.call(route);
          return tls;
        } on Object {
          socket?.destroy();
          rethrow;
        }
      }

      Future<SecureSocket> connect() async {
        final getRelay = relayPort;
        final core = routes == null && getRelay == null
            ? null
            : NodeNetwork.current;
        if (core == null) {
          return dial(uri.host, uri.port, null, 'direct');
        }
        try {
          return await dial(
            uri.host,
            uri.port,
            directTimeout ?? core.directTimeout,
            'direct',
          );
        } on SocketException {
          checkCancelled();
        } on TimeoutException {
          checkCancelled();
        }
        final clock = Stopwatch()..start();
        final budget = relayTimeout ?? core.roamTimeout;
        final previous = selecting;
        final gate = Completer<void>();
        // A waiter timing out must not let its successor bypass the old owner.
        selecting = previous.then((_) => gate.future);
        ForwardRoute? active;
        void discard() {
          final old = active;
          active = null;
          if (old == null) return;
          if (old._key == lastSuccess) lastSuccess = null;
          old.discard?.call();
        }

        try {
          await previous.timeout(budget);
          checkCancelled();
          final candidates =
              routes?.call() ?? [ForwardRoute('easytier', getRelay!)];
          final best = candidates.indexWhere(
            (route) => route._key == lastSuccess,
          );
          Map<String, dynamic> schedule = {
            'routes': candidates.length,
            'preferred': best < 0 ? null : best,
            'budgetMs': budget.inMilliseconds,
          };
          var event = 'begin';
          int? port;
          while (true) {
            checkCancelled();
            final now = clock.elapsedMilliseconds;
            final response = core._request({
              'op': 'next',
              'schedule': schedule,
              'elapsedMs': now,
              'event': event,
            });
            final step = jsonDecode(response) as Map<String, dynamic>;
            schedule = step['schedule'] as Map<String, dynamic>;
            final action = step['action'] as Map<String, dynamic>;
            if (action['kind'] == 'stop') break;
            final end =
                now +
                (action['timeoutMs'] as int) +
                (action['delayMs'] as int? ?? 0);
            Duration remaining() {
              final left = end - clock.elapsedMilliseconds;
              if (left <= 0) throw TimeoutException('Route deadline elapsed.');
              return Duration(milliseconds: left);
            }

            if (action['kind'] == 'open') {
              discard();
              active = candidates[action['index'] as int];
              try {
                final timeout = remaining();
                port = await active!.open().timeout(timeout);
                event = port != null && port > 0 && port <= 65535
                    ? 'opened'
                    : 'unavailable';
              } on TimeoutException {
                event = 'unavailable';
              } on SocketException {
                event = 'unavailable';
              }
              continue;
            }
            final delay = action['delayMs'] as int;
            if (delay > 0) {
              await Future<void>.delayed(Duration(milliseconds: delay));
            }
            checkCancelled();
            try {
              final connected = await dial(
                InternetAddress.loopbackIPv4,
                port!,
                remaining(),
                active!.name,
              );
              lastSuccess = active!._key;
              // Keep the verified forward for HTTP and WebSocket.
              active = null;
              return connected;
            } on TimeoutException {
              event = 'timeout';
            } on SocketException {
              event = 'notReady';
            }
            // HandshakeException is terminal. No request has been sent yet.
          }
          throw const SocketException('All configured routes are unavailable.');
        } finally {
          try {
            discard();
          } finally {
            gate.complete();
          }
        }
      }

      return ConnectionTask.fromSocket(connect(), () {
        cancelled = true;
        cancelAttempt?.call();
      });
    };
}

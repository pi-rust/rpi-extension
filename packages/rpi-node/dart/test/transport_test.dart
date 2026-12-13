import 'dart:async';
import 'dart:convert';
import 'dart:ffi';
import 'dart:io';

import 'package:crypto/crypto.dart';
import 'package:rpi_node/rpi_node.dart';
import 'package:test/test.dart';

// Consume the ClientHello but never answer it. Closing the client must produce
// EOF here even though the TLS handshake has not completed.
Future<({Uri uri, Future<void> hello, Future<void> closed})> stalledPeer({
  bool hangUp = false,
}) async {
  final server = await ServerSocket.bind(InternetAddress.loopbackIPv4, 0);
  addTearDown(server.close);
  final hello = Completer<void>();
  final closed = Completer<void>();
  server.listen((socket) {
    addTearDown(socket.destroy);
    socket.listen((_) {
      if (!hello.isCompleted) hello.complete();
      if (hangUp) socket.destroy();
    }, onDone: () => closed.complete());
  });
  return (
    uri: Uri.parse('https://127.0.0.1:${server.port}'),
    hello: hello.future,
    closed: closed.future,
  );
}

void main() {
  late SecurityContext context;
  late String pin;
  late HttpServer server;
  late int opens;
  late int requests;
  setUpAll(() async {
    NodeNetwork.initialize(
      DynamicLibrary.open(Platform.environment['RPI_NODE_MOBILE_LIBRARY']!),
    );
    final temp = await Directory.systemTemp.createTemp('node-tls-');
    addTearDown(() => temp.delete(recursive: true));
    final cert = '${temp.path}/cert.pem';
    final key = '${temp.path}/key.pem';
    final result = await Process.run('openssl', [
      'req',
      '-x509',
      '-newkey',
      'rsa:2048',
      '-nodes',
      '-days',
      '1',
      '-subj',
      '/CN=localhost',
      '-keyout',
      key,
      '-out',
      cert,
    ]);
    expect(result.exitCode, 0, reason: result.stderr.toString());
    context = SecurityContext()
      ..useCertificateChain(cert)
      ..usePrivateKey(key);
    final pem = await File(cert).readAsLines();
    pin = sha256
        .convert(
          base64Decode(pem.where((line) => !line.startsWith('---')).join()),
        )
        .toString();
  });
  setUp(() async {
    opens = requests = 0;
    server = await HttpServer.bindSecure(
      InternetAddress.loopbackIPv4,
      0,
      context,
    );
    addTearDown(() => server.close(force: true));
    server.listen((req) async {
      requests++;
      if (WebSocketTransformer.isUpgradeRequest(req)) {
        final ws = await WebSocketTransformer.upgrade(req);
        ws.listen(ws.add, onDone: ws.close);
        return;
      }
      final size = await req.fold<int>(0, (n, part) => n + part.length);
      req.response.write('${req.headers.value(HttpHeaders.hostHeader)} $size');
      await req.response.close();
    });
  });

  HttpClient clientFor(
    Uri uri, {
    String? fingerprint,
    Duration? timeout,
    int? forwardPort,
  }) {
    final client = pinnedNodeClient(
      uri,
      fingerprint ?? pin,
      directTimeout: timeout,
      routes: () => [
        ForwardRoute('relay', () async {
          opens++;
          return forwardPort ?? server.port;
        }),
      ],
    )..findProxy = (_) => 'DIRECT';
    addTearDown(() => client.close(force: true));
    return client;
  }

  test(
    'direct EOF before a certificate tries the pinned forward exactly once',
    () async {
      final peer = await stalledPeer(hangUp: true);
      final client = clientFor(peer.uri);
      final req = await client.postUrl(peer.uri);
      req.add(List.filled(512 * 1024, 42));
      final response = await req.close();
      expect(
        await utf8.decoder.bind(response).join(),
        '${peer.uri.authority} 524288',
      );
      expect(opens, 1);
      expect(requests, 1);
    },
  );

  test(
    'direct timeout closes the stalled connection before retry completes',
    () async {
      final peer = await stalledPeer();
      final client = clientFor(
        peer.uri,
        timeout: const Duration(milliseconds: 400),
      );
      final response = await (await client.getUrl(peer.uri)).close();
      await response.drain<void>();
      await peer.closed.timeout(const Duration(seconds: 2));
      expect(opens, 1);
      expect(requests, 1);
    },
  );

  for (final forwarded in [false, true]) {
    test(
      'close cancels a stalled ${forwarded ? 'forward' : 'direct'} handshake',
      () async {
        final peer = await stalledPeer();
        final uri = forwarded
            ? (await stalledPeer(hangUp: true)).uri
            : peer.uri;
        final client = clientFor(
          uri,
          timeout: const Duration(seconds: 15),
          forwardPort: peer.uri.port,
        );
        final result = expectLater(
          client.getUrl(uri),
          throwsA(isA<SocketException>()),
        );
        await peer.hello.timeout(const Duration(seconds: 2));
        client.close(force: true);
        await result.timeout(const Duration(seconds: 2));
        await peer.closed.timeout(const Duration(seconds: 2));
        expect(opens, forwarded ? 1 : 0);
        expect(requests, 0);
      },
    );
  }

  test('a direct pin mismatch never opens a forward', () async {
    final uri = Uri.parse('https://127.0.0.1:${server.port}');
    final client = clientFor(uri, fingerprint: '0' * 64);
    await expectLater(client.getUrl(uri), throwsA(isA<HandshakeException>()));
    expect(opens, 0);
    expect(requests, 0);
  });

  test('a forwarded pin mismatch stops before the next route', () async {
    final peer = await stalledPeer(hangUp: true);
    final client = pinnedNodeClient(
      peer.uri,
      '0' * 64,
      routes: () => [
        for (final label in ['first', 'second'])
          ForwardRoute(label, () async {
            opens++;
            return server.port;
          }),
      ],
    )..findProxy = (_) => 'DIRECT';
    addTearDown(() => client.close(force: true));
    await expectLater(
      client.getUrl(peer.uri),
      throwsA(isA<HandshakeException>()),
    );
    expect(opens, 1);
    expect(requests, 0);
  });

  test('WebSocket upgrades still work over the pinned connection', () async {
    final uri = Uri.parse('https://127.0.0.1:${server.port}');
    final ws = await WebSocket.connect(
      uri.replace(scheme: 'wss').toString(),
      customClient: clientFor(uri),
    );
    addTearDown(ws.close);
    ws.add('ping');
    expect(await ws.first, 'ping');
    expect(requests, 1);
  });
}

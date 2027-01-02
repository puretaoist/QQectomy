import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:qqectomy/api/echo_controller.dart';
import 'package:qqectomy/api/echo_models.dart';
import 'package:qqectomy/features/media/voice_player_controller.dart';
import 'package:qqectomy/features/notifications/notifications_controller.dart';
import 'package:qqectomy/ui/pages/chats_tab.dart';
import 'package:qqectomy/ui/pages/home_shell.dart';
import 'package:qqectomy/ui/prefs/ui_prefs.dart';
import 'package:qqectomy/ui/theme/telegram_theme.dart';
import 'package:qqectomy/ui/widgets/voice_message_bubble.dart';

import 'chat_fixture.dart';

class _FakeVoiceBackend implements VoiceAudioBackend {
  final _playing = StreamController<bool>.broadcast();
  final _position = StreamController<Duration>.broadcast();
  final _duration = StreamController<Duration>.broadcast();
  final _completed = StreamController<bool>.broadcast();

  final List<String> openedPaths = <String>[];
  final List<double> appliedRates = <double>[];
  final List<Duration> seeks = <Duration>[];
  int pauseCalls = 0;
  bool currentPlaying = false;

  @override
  Stream<bool> get playingStream => _playing.stream;

  @override
  Stream<Duration> get positionStream => _position.stream;

  @override
  Stream<Duration> get durationStream => _duration.stream;

  @override
  Stream<bool> get completedStream => _completed.stream;

  @override
  Future<void> open(String pathOrUrl) async {
    openedPaths.add(pathOrUrl);
    currentPlaying = true;
    _duration.add(const Duration(seconds: 10));
    _playing.add(true);
  }

  @override
  Future<void> playOrPause() async {
    currentPlaying = !currentPlaying;
    _playing.add(currentPlaying);
  }

  @override
  Future<void> pause() async {
    pauseCalls++;
    currentPlaying = false;
    _playing.add(false);
  }

  @override
  Future<void> seek(Duration position) async {
    seeks.add(position);
    _position.add(position);
  }

  @override
  Future<void> setRate(double rate) async {
    appliedRates.add(rate);
  }

  @override
  Future<void> dispose() async {
    await _playing.close();
    await _position.close();
    await _duration.close();
    await _completed.close();
  }
}

void main() {
  group('shouldShowSystemNotification', () {
    final msg = EchoMessage(
      id: 'm1',
      conversationId: 'dm:alice',
      senderId: 'alice',
      senderName: 'Alice',
      body: '你好',
      transport: TransportKind.nostr,
      encrypted: true,
      outgoing: false,
      status: MessageStatus.delivered,
      createdAt: 1700000000,
    );

    const activeConv = EchoConversation(
      id: 'dm:alice',
      kind: ConversationKind.direct,
      title: 'Alice',
    );

    test('shows notification when app is backgrounded', () {
      expect(
        shouldShowSystemNotification(
          enabled: true,
          inAppBannerEnabled: true,
          appLocked: false,
          lifecycle: AppLifecycleState.paused,
          message: msg,
          activeConversationId: 'dm:alice',
          conversation: activeConv,
        ),
        isTrue,
      );
    });

    test('suppresses in foreground when in-app banner is enabled', () {
      expect(
        shouldShowSystemNotification(
          enabled: true,
          inAppBannerEnabled: true,
          appLocked: false,
          lifecycle: AppLifecycleState.resumed,
          message: msg,
          activeConversationId: 'dm:bob',
          conversation: activeConv,
        ),
        isFalse,
      );
    });

    test('shows in foreground for other chat when in-app banner is off', () {
      expect(
        shouldShowSystemNotification(
          enabled: true,
          inAppBannerEnabled: false,
          appLocked: false,
          lifecycle: AppLifecycleState.resumed,
          message: msg,
          activeConversationId: 'dm:bob',
          conversation: activeConv,
        ),
        isTrue,
      );
    });

    test('suppresses when locked, outgoing, disabled, muted, or archived', () {
      expect(
        shouldShowSystemNotification(
          enabled: false,
          inAppBannerEnabled: false,
          appLocked: false,
          lifecycle: AppLifecycleState.paused,
          message: msg,
          activeConversationId: null,
          conversation: activeConv,
        ),
        isFalse,
      );
      expect(
        shouldShowSystemNotification(
          enabled: true,
          inAppBannerEnabled: false,
          appLocked: true,
          lifecycle: AppLifecycleState.paused,
          message: msg,
          activeConversationId: null,
          conversation: activeConv,
        ),
        isFalse,
      );
      expect(
        shouldShowSystemNotification(
          enabled: true,
          inAppBannerEnabled: false,
          appLocked: false,
          lifecycle: AppLifecycleState.paused,
          message: msg,
          activeConversationId: null,
          conversation: const EchoConversation(
            id: 'dm:alice',
            kind: ConversationKind.direct,
            title: 'Alice',
            muted: true,
          ),
        ),
        isFalse,
      );
      expect(
        shouldShowSystemNotification(
          enabled: true,
          inAppBannerEnabled: false,
          appLocked: false,
          lifecycle: AppLifecycleState.paused,
          message: msg,
          activeConversationId: null,
          conversation: const EchoConversation(
            id: 'dm:alice',
            kind: ConversationKind.direct,
            title: 'Alice',
            archived: true,
          ),
        ),
        isFalse,
      );
    });

    test('UiPrefs persists systemNotifications flag', () {
      const prefs = UiPrefs(systemNotifications: false);
      final roundTrip = UiPrefs.fromJson(prefs.toJson());
      expect(roundTrip.systemNotifications, isFalse);
      expect(
        UiPrefs.fromJson(const <String, dynamic>{}).systemNotifications,
        isTrue,
      );
    });
  });

  group('Telegram-style VoicePlayerController & voice bubble', () {
    test('generateVoiceWaveform is deterministic and bounded', () {
      final a = generateVoiceWaveform('voice_123.m4a:16000');
      final b = generateVoiceWaveform('voice_123.m4a:16000');
      final c = generateVoiceWaveform('voice_456.m4a:24000');
      expect(a.length, 32);
      expect(a, equals(b));
      expect(a, isNot(equals(c)));
      for (final v in a) {
        expect(v, inInclusiveRange(0.14, 1.0));
      }
    });

    test('estimateVoiceDuration and formatVoiceDuration match 32kbps AAC', () {
      expect(estimateVoiceDuration(0), Duration.zero);
      expect(estimateVoiceDuration(16000), const Duration(seconds: 4));
      expect(formatVoiceDuration(const Duration(seconds: 4)), '0:04');
      expect(formatVoiceDuration(const Duration(seconds: 125)), '2:05');
    });

    test('enforces single active track, global speed, and seek', () async {
      final fake = _FakeVoiceBackend();
      final ctrl = VoicePlayerController(createBackend: () => fake);
      addTearDown(ctrl.dispose);

      await ctrl.togglePlay('voice_a.m4a');
      await Future<void>.delayed(Duration.zero);
      expect(ctrl.isTrackPlaying('voice_a.m4a'), isTrue);
      expect(ctrl.durationFor('voice_a.m4a'), const Duration(seconds: 10));

      ctrl.cycleSpeed();
      expect(ctrl.speed, 1.5);
      expect(ctrl.speedLabel, '1.5x');

      await ctrl.seekFraction('voice_a.m4a', 0.5);
      expect(fake.seeks.last, const Duration(seconds: 5));

      // 播放 B 自动切走 A 并继承全局 1.5x 倍速，同时保留 A 的已解码真实时长
      await ctrl.togglePlay('voice_b.m4a');
      await Future<void>.delayed(Duration.zero);
      expect(fake.pauseCalls, greaterThanOrEqualTo(1));
      expect(ctrl.isTrackPlaying('voice_a.m4a'), isFalse);
      expect(ctrl.isTrackPlaying('voice_b.m4a'), isTrue);
      expect(fake.appliedRates.last, 1.5);
      expect(ctrl.durationFor('voice_a.m4a'), const Duration(seconds: 10));
    });

    testWidgets('renders play button, waveform, duration, and switches track', (
      tester,
    ) async {
      TelegramColors.use(
        resolveThemePalette(themeId: 'day_night', dark: false),
      );
      final fake = _FakeVoiceBackend();
      final ctrl = VoicePlayerController(createBackend: () => fake);
      addTearDown(ctrl.dispose);

      await tester.pumpWidget(
        MaterialApp(
          home: Scaffold(
            body: Column(
              children: <Widget>[
                VoiceMessageContent(
                  pathOrUrl: 'voice_1.m4a',
                  sizeBytes: 20000,
                  foreground: Colors.black87,
                  outgoing: true,
                  trailingMeta: const Text('12:30'),
                  controller: ctrl,
                ),
                VoiceMessageContent(
                  pathOrUrl: 'voice_2.m4a',
                  sizeBytes: 12000,
                  foreground: Colors.black87,
                  outgoing: false,
                  controller: ctrl,
                ),
              ],
            ),
          ),
        ),
      );

      expect(find.byIcon(Icons.play_arrow_rounded), findsNWidgets(2));
      expect(find.text('0:05'), findsOneWidget);
      expect(find.text('0:03'), findsOneWidget);
      expect(find.text('12:30'), findsOneWidget);

      await tester.tap(find.byIcon(Icons.play_arrow_rounded).first);
      await tester.pumpAndSettle();
      expect(find.byIcon(Icons.pause_rounded), findsOneWidget);
      expect(find.text('1x'), findsOneWidget);

      await tester.tap(find.text('1x'));
      await tester.pump();
      expect(find.text('1.5x'), findsOneWidget);
    });

    testWidgets('手机窄屏下 HomeShell 挂载系统通知桥后仍铺满全屏不白屏', (tester) async {
      tester.view.physicalSize = const Size(390, 844);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.reset);

      final fixture = ChatFixture();
      final ctrl = EchoController(fixture);
      await ctrl.bootstrap('/tmp/phone_home_shell');

      await tester.pumpWidget(
        ProviderScope(
          overrides: [echoControllerProvider.overrideWith((_) => ctrl)],
          child: const MaterialApp(home: HomeShell()),
        ),
      );
      await tester.pumpAndSettle();

      expect(tester.getSize(find.byType(ChatsTab)), const Size(390, 844));
      expect(find.text('QQectomy'), findsOneWidget);
    });
  });
}

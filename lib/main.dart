import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:media_kit/media_kit.dart';
import 'package:path_provider/path_provider.dart';

import 'api/echo_controller.dart';
import 'features/ai/ai_binding.dart';
import 'features/voice/voice_bar.dart';
import 'ui/pages/home_shell.dart';
import 'ui/prefs/ui_prefs.dart';
import 'ui/theme/telegram_theme.dart';
import 'ui/widgets/telegram_avatar.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  MediaKit.ensureInitialized();
  runApp(const ProviderScope(child: EchoApp()));
}

class EchoApp extends ConsumerStatefulWidget {
  const EchoApp({super.key});

  @override
  ConsumerState<EchoApp> createState() => _EchoAppState();
}

class _EchoAppState extends ConsumerState<EchoApp> {
  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) async {
      final dir = await getApplicationDocumentsDirectory();
      final coreDir = '${dir.path}/qqectomy_core';
      final ctrl = ref.read(echoControllerProvider);
      ctrl.onAccountDirectoryChanged = (accountDir) {
        ref.read(uiPrefsProvider.notifier).bindDirectory(accountDir);
      };
      await ref.read(uiPrefsProvider.notifier).bindDirectory(coreDir);
      await ctrl.bootstrap(coreDir);
    });
  }

  @override
  Widget build(BuildContext context) {
    final palette = applyThemePalette(ref);
    final prefs = ref.watch(uiPrefsProvider);
    final ctrl = ref.watch(echoControllerProvider);
    ref.watch(botManagerProvider);

    return MaterialApp(
      title: 'QQectomy',
      debugShowCheckedModeBanner: false,
      theme: buildTelegramTheme(palette: palette),
      builder: (ctx, child) {
        final mq = MediaQuery.of(ctx);
        return MediaQuery(
          data: mq.copyWith(textScaler: TextScaler.linear(prefs.fontScale)),
          child: Stack(
            children: [
              Positioned.fill(
                child: AvatarRepairScope(
                  onRepair: ctrl.repairAvatar,
                  child: child ?? const SizedBox.shrink(),
                ),
              ),
              const Positioned(top: 0, left: 0, right: 0, child: VoiceBar()),
            ],
          ),
        );
      },
      home: ctrl.appLocked
          ? const _AppLockScreen()
          : HomeShell(key: ValueKey(ctrl.identity?.pubkeyHex)),
    );
  }
}

class _AppLockScreen extends ConsumerStatefulWidget {
  const _AppLockScreen();

  @override
  ConsumerState<_AppLockScreen> createState() => _AppLockScreenState();
}

class _AppLockScreenState extends ConsumerState<_AppLockScreen> {
  final TextEditingController _pinCtl = TextEditingController();
  String? _error;

  @override
  void dispose() {
    _pinCtl.dispose();
    super.dispose();
  }

  Future<void> _unlock() async {
    final ok =
        await ref.read(echoControllerProvider).unlockAppWithPin(_pinCtl.text);
    if (!ok && mounted) {
      setState(() => _error = 'PIN 不正确，请重试');
      _pinCtl.clear();
    }
  }

  @override
  Widget build(BuildContext context) => Scaffold(
        backgroundColor: TelegramColors.bgApp,
        body: Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 320),
            child: Padding(
              padding: const EdgeInsets.all(24),
              child: Column(
                mainAxisSize: MainAxisSize.min,
                children: <Widget>[
                  Icon(Icons.lock_rounded,
                      size: 52, color: TelegramColors.accent),
                  const SizedBox(height: 14),
                  Text(
                    'QQectomy 已锁定',
                    style: TextStyle(
                      fontSize: 20,
                      fontWeight: FontWeight.w700,
                      color: TelegramColors.textPrimary,
                    ),
                  ),
                  const SizedBox(height: 6),
                  Text(
                    '请输入应用锁 PIN 解锁本地加密账号',
                    style: TextStyle(
                      fontSize: 13.5,
                      color: TelegramColors.textSecondary,
                    ),
                  ),
                  const SizedBox(height: 18),
                  TextField(
                    controller: _pinCtl,
                    obscureText: true,
                    autofocus: true,
                    keyboardType: TextInputType.number,
                    onSubmitted: (_) => _unlock(),
                    decoration: InputDecoration(
                      labelText: '应用锁 PIN',
                      errorText: _error,
                    ),
                  ),
                  const SizedBox(height: 16),
                  SizedBox(
                    width: double.infinity,
                    child: FilledButton(
                      onPressed: _unlock,
                      child: const Text('解锁'),
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
      );
}

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:media_kit/media_kit.dart';
import 'package:path_provider/path_provider.dart';

import 'api/echo_controller.dart';
import 'ui/pages/home_shell.dart';
import 'ui/prefs/ui_prefs.dart';
import 'ui/theme/telegram_theme.dart';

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
      await ref.read(uiPrefsProvider.notifier).bindDirectory(coreDir);
      await ref.read(echoControllerProvider).bootstrap(coreDir);
    });
  }

  @override
  Widget build(BuildContext context) {
    final palette = applyThemePalette(ref);
    final prefs = ref.watch(uiPrefsProvider);

    return MaterialApp(
      title: 'QQectomy',
      debugShowCheckedModeBanner: false,
      theme: buildTelegramTheme(palette: palette),
      builder: (ctx, child) {
        final mq = MediaQuery.of(ctx);
        return MediaQuery(
          data: mq.copyWith(textScaler: TextScaler.linear(prefs.fontScale)),
          child: child ?? const SizedBox.shrink(),
        );
      },
      home: const HomeShell(),
    );
  }
}

import 'ai_models.dart';

class BotInvocation {
  final String id;
  final AiContext context;

  const BotInvocation(this.id, [this.context = const AiContext()]);

  factory BotInvocation.fromCore(Object? value) {
    if (value is String && value.isNotEmpty) return BotInvocation(value);
    if (value case {'request_id': String id, 'context': final history}
        when id.isNotEmpty) {
      return BotInvocation(id, AiContext.fromCore(history));
    }
    throw const AiFailure('Bot 请求未获授权');
  }
}

typedef _Turn = ({int speaker, String question, String answer});

class AiContext {
  final int _speaker;
  final List<_Turn> _turns;

  const AiContext() : _speaker = 0, _turns = const [];
  const AiContext._(this._speaker, this._turns);

  factory AiContext.fromCore(Object? value) {
    if (value case {'speaker': int speaker, 'turns': List rows}
        when speaker >= 0 && rows.length <= 6) {
      final turns = <_Turn>[];
      for (final row in rows) {
        if (row
            case {
              'speaker': int member,
              'question': String question,
              'answer': String answer,
            }
            when member >= 0 && (member == 0) == (speaker == 0)) {
          final q = HostedBot.sanitizePrompt(question);
          final a = HostedBot.sanitizePrompt(answer);
          if (q != null && a != null) {
            turns.add((speaker: member, question: q, answer: a));
          }
        }
      }
      return AiContext._(speaker, turns);
    }
    return const AiContext();
  }

  bool get group => _speaker > 0;

  Map<String, String> _user(int speaker, String text) => {
    'role': 'user',
    'content': speaker == 0 ? text : '[成员 $speaker] $text',
  };

  Iterable<Map<String, String>> messages(String prompt) sync* {
    for (final turn in _turns) {
      yield _user(turn.speaker, turn.question);
      yield {'role': 'assistant', 'content': turn.answer};
    }
    yield _user(_speaker, prompt);
  }
}

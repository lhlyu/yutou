"""Read visible text from Ratatui's ANSI output for PTY interaction assertions."""
import re
import unicodedata


class Screen:
    def __init__(self, width, height):
        self.width, self.height = width, height
        self.cells = [[' ' for _ in range(width)] for _ in range(height)]
        self.x = self.y = 0

    def parse(self, output):
        text = output.decode(errors='replace')
        index = 0
        while index < len(text):
            if text[index] == '\x1b':
                match = re.match(r'\x1b\[([0-?]*)([ -/]*)([@-~])', text[index:])
                if match:
                    params, _, command = match.groups()
                    values = [int(n) if n.isdigit() else 0 for n in params.split(';')]
                    n = values[0] or 1
                    if command in 'Hf':
                        self.y = n - 1
                        self.x = (values[1] or 1) - 1 if len(values) > 1 else 0
                    elif command == 'G':
                        self.x = n - 1
                    elif command == 'A':
                        self.y = max(0, self.y - n)
                    elif command == 'B':
                        self.y = min(self.height - 1, self.y + n)
                    elif command == 'C':
                        self.x += n
                    elif command == 'D':
                        self.x = max(0, self.x - n)
                    elif command == 'J' and values[0] == 2:
                        self.cells = [[' '] * self.width for _ in range(self.height)]
                    elif command == 'K' and self.y < self.height:
                        for x in range(self.x, self.width):
                            self.cells[self.y][x] = ' '
                    index += len(match.group())
                    continue
                if text[index:index + 2] == '\x1b]':
                    end = text.find('\x07', index)
                    index = end + 1 if end >= 0 else len(text)
                    continue
                index += 2
                continue
            ch = text[index]
            index += 1
            if ch == '\r':
                self.x = 0
            elif ch == '\n':
                self.y += 1
            elif ch.isprintable():
                width = 0 if unicodedata.combining(ch) else 2 if unicodedata.east_asian_width(ch) in 'WF' else 1
                if 0 <= self.y < self.height and 0 <= self.x < self.width:
                    self.cells[self.y][self.x] = ch
                    if width == 2 and self.x + 1 < self.width:
                        self.cells[self.y][self.x + 1] = ''
                self.x += width
        return [''.join(row).rstrip() for row in self.cells]

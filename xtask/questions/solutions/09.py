from datetime import datetime
def read(text):
    for form in ("%Y-%m-%d", "%d %B %Y", "%B %d, %Y", "%d.%m.%Y"):
        try:
            return datetime.strptime(text, form)
        except ValueError:
            pass
found = sorted(read(l) for l in open("/task/dates.txt").read().splitlines())
print(", ".join(d.strftime("%Y-%m-%d") for d in found))

head, section, rest = open("/task/settings.ini").read().partition("[metrics]")
with open("/task/settings.ini", "w") as f:
    f.write(head + section + rest.replace("\nport = 8080", "\nport = 9191", 1))
"done"

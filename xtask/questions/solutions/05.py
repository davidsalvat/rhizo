import re
len(set(re.findall(r"[a-z]+(?:'[a-z]+)*", open("/task/page.txt").read().lower())))

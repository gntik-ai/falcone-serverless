import hashlib
import re


def main(params):
    if 'items' in params:
        items = params['items']
        return dict(count=len(items), total=sum(i['price'] * i['quantity'] for i in items),
                    names=sorted(i['name'].upper() for i in items))
    if 'text' in params:
        date = re.search(r'(\d{4})-(\d{2})-(\d{2})', params['text'])
        return dict(orders=re.findall(r'order (\d+)', params['text']),
                    date=dict(zip(('year', 'month', 'day'), date.groups())) if date else None)
    if 'message' in params:
        return dict(sha256=hashlib.sha256(params['message'].encode()).hexdigest())
    return params

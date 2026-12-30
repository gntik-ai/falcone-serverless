package main

import (
	"falcone.local/go-profile/bindings"
)

func Main(p map[string]string) (map[string]any, error) {
	if name, ok := p["secret"]; ok {
		value, err := falcone.Secret(name)
		if err != nil {
			return map[string]any{"error": err.Error()}, nil
		}
		return map[string]any{"secret": value}, nil
	}
	attempts := 1
	if p["repeat"] == "21" {
		attempts = 21
	}
	requestBody := []byte{0, 255, 195, 169}
	if mode, ok := p["large"]; ok {
		requestBody = make([]byte, 65536)
		for i := range requestBody {
			if mode == "text" {
				if i%2 == 0 {
					requestBody[i] = 195
				} else {
					requestBody[i] = 169
				}
			} else {
				requestBody[i] = byte(i)
			}
		}
	}
	var r falcone.Response
	var err error
	for i := 0; i < attempts; i++ {
		r, err = falcone.HTTP("POST", p["url"], map[string]string{"x-function": "café"}, requestBody)
		if err != nil {
			return map[string]any{"error": err.Error()}, nil
		}
	}
	if _, ok := p["large"]; ok {
		sum := 0
		for _, value := range r.Body {
			sum += int(value)
		}
		return map[string]any{"status": r.Status, "length": len(r.Body), "sum": sum, "headerCount": len(r.Headers)}, nil
	}
	body := make([]int, len(r.Body))
	for i, value := range r.Body {
		body[i] = int(value)
	}
	return map[string]any{"status": r.Status, "headers": r.Headers, "body": body, "text": r.Text()}, nil
}

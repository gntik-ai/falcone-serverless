package main

import (
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"sort"
	"strings"
)

type Params struct {
	Items []struct {
		Name     string  `json:"name"`
		Price    float64 `json:"price"`
		Quantity int     `json:"quantity"`
	} `json:"items"`
	Mode string `json:"mode"`
}

// Main demonstrates standard-library processing; the modes exercise beta errors/logs.
func Main(p Params) (any, error) {
	switch p.Mode {
	case "error":
		fmt.Println("before error")
		return nil, errors.New("bad input")
	case "panic":
		panic("panic input")
	case "nil-panic":
		panic(nil)
	case "long-error":
		return nil, errors.New(strings.Repeat("é", 3000))
	case "long-panic":
		panic(strings.Repeat("é", 3000))
	case "log-lines":
		for i := 0; i < 250; i++ {
			fmt.Println("y")
		}
		return 1, nil
	case "log-bytes":
		fmt.Print(strings.Repeat("é", 10000))
		return 2, nil
	case "prints":
		fmt.Print("head")
		fmt.Fprintln(os.Stderr, "tail")
		println("builtin")
		fmt.Print("end")
		return 3, nil
	case "echo":
		return json.RawMessage(`null`), nil
	}
	names := make([]string, 0, len(p.Items))
	total := float64(0)
	for _, item := range p.Items {
		names = append(names, strings.ToUpper(item.Name))
		total += item.Price * float64(item.Quantity)
	}
	sort.Strings(names)
	fmt.Println("items", len(p.Items))
	return map[string]any{"count": len(p.Items), "names": names, "total": total}, nil
}
